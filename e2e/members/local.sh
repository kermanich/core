#!/bin/bash
# `member add` as root in a terminal, a real core, and the asking half of `setup --member`, on one Linux machine:
#   local.sh <folder with kermanich, kermanich-core, kermanich-node and the test program of kermanich-setup>
# Nothing outside is touched: it has its own mounts, network and process IDs. Setup itself (packages, units) needs
# virtual machines: `join.sh`.
set -uo pipefail
if [ -z "${INSIDE:-}" ]; then
    INSIDE=1 exec unshare --mount --net --pid --fork --mount-proc "$0" "$@"
fi
IN=$(realpath "$1") W=$(mktemp -d) FAILED=0
trap 'rm -rf "$W"' EXIT
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 0.3; done; }

ip link set lo up; ip address add 192.0.2.1/24 dev lo
mount --make-rprivate /
# The new machine is this one with other folders, so both have their own view of the mounts.
mkdir -p "$W/etc"
cp /etc/passwd /etc/group "$W/etc/"
for u in 981:kermanich 982:openbao 983:kermanich-courier; do
    echo "${u#*:}:x:${u%:*}:${u%:*}::/:/bin/false" >> "$W/etc/passwd"; echo "${u#*:}:x:${u%:*}:" >> "$W/etc/group"
done
mount --bind "$W/etc/passwd" /etc/passwd; mount --bind "$W/etc/group" /etc/group
folders="/etc/kermanich /etc/openbao /var/lib/kermanich /var/lib/kermanich-courier /var/lib/kermanich-node /run/kermanich /usr/local/lib/kermanich"
made=
for d in $folders; do [ -d "$d" ] || { mkdir -p "$d"; made="$d $made"; }; done
trap 'rm -rf "$W"; cd /; for d in $made; do umount "$d" 2>/dev/null; rmdir "$d" 2>/dev/null; done' EXIT
own_folders() { for d in $folders; do mount -t tmpfs none "$d"; done; cp "$IN/kermanich-node" /usr/local/lib/kermanich/; }
own_folders

# ---- the first member, as setup leaves it ----
printf 'installation: e2e\nnode:\n  name: m1\n' > /etc/kermanich/installation.yaml
printf 'name: m1\naddress: "192.0.2.1:14611"\nopenbao: "1"\n' > /etc/kermanich/member.yaml
touch /var/lib/kermanich/new-store
head -c 32 /dev/urandom > /var/lib/kermanich/state.key
for f in /etc/openbao/seal.key /etc/openbao/members.key /etc/openbao/members.pem /var/lib/kermanich-courier/login.key; do
    echo "test value of $f" > $f
done
core() { "$IN/kermanich-core" >> "$W/core.log" 2>&1 & CORE=$!; }
core
k() { "$IN/kermanich" "$@"; }
check "the core starts" until_ok 30 k member list
k member list

cat > "$W/terminal.py" <<'P'
# Runs a command in a terminal: what it shows goes to a file, and what comes through a pipe is typed.
import os, pty, select, sys
keys, screen, end = os.open(sys.argv[1] + ".keys", os.O_RDWR), open(sys.argv[1] + ".screen", "ab", 0), sys.argv[1] + ".end"
pid, tty = pty.fork()
if pid == 0:
    os.execvp(sys.argv[2], sys.argv[2:])
while True:
    ready = select.select([tty, keys], [], [])[0]
    if keys in ready:
        os.write(tty, os.read(keys, 4096))
    if tty in ready:
        try:
            b = os.read(tty, 4096)
        except OSError:
            break
        if not b:
            break
        screen.write(b)
open(end, "w").write(str(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])))
P
sits() { rm -f "$W"/p.*; mkfifo "$W/p.keys"; : > "$W/p.screen"; python3 -I "$W/terminal.py" "$W/p" "$@" & }
shows() { grep -qF -- "$1" "$W/p.screen"; }
types() { echo "$1" > "$W/p.keys"; }
ended() { [ "$(cat "$W/p.end" 2>/dev/null)" = "$1" ]; }
# asks NAME TOKEN: a new machine with folders of its own asks as setup does, and leaves what it got in $W/NAME.
asks() {
    mkdir -p "$W/$1"; rm -f "$W/$1/log" "$W/$1/end"
    IN=$IN W=$W NAME=$1 TOKEN=$2 folders=$folders unshare --mount bash -c '
        # The first machine is not to be seen from here.
        for d in $folders; do mount -t tmpfs none "$d"; done
        cp "$IN/kermanich-node" /usr/local/lib/kermanich/
        KERMANICH_TOKEN=$TOKEN KERMANICH_GOT=$W/$NAME/got "$IN/setup-test" --ignored --exact --nocapture handing::tests::a_new_machine_asks > "$W/$NAME/log" 2>&1
        echo $? > "$W/$NAME/end"' &
}
code() { sed -n 's/.*The code of this machine: \([0-9A-Z-]*\).*/\1/p' "$W/$1/log" 2>/dev/null | tail -1; }
has_code() { [ -n "$(code "$1")" ]; }
asked() { [ "$(cat "$W/$1/end" 2>/dev/null)" = "$2" ]; }

say "== one command and one code"
sits "$IN/kermanich" member add m2
check "it prints the command" until_ok 10 shows "sudo kermanich setup --join kc1."
token=$(grep -o 'kc1\.[^[:space:]]*' "$W/p.screen" | head -1)
asks m2 "$token"
check "the new machine shows a code" until_ok 20 has_code m2
check "the first one asks for it" until_ok 10 shows "m2 asks to join as 192.0.2.2:14611"
c=$(code m2)
check "without showing it" eval '! shows "$c"'
check "nor does the list" eval 'k member list | grep "m2: asks" && ! k member list | grep -F "$c"'
types 0000-0000-0000-0000
check "a wrong code is refused" until_ok 10 shows "not the code of the machine that asks"
sleep 3
check "and nothing came to the new machine" [ ! -e "$W/m2/got" ]
types "$(echo "$c" | tr 'A-Z-' 'a-z ')"
check "the right one, in small letters, is taken" until_ok 30 ended 0
check "the new machine has got the keys" until_ok 5 asked m2 0
check "the right ones" grep -q "test value of /etc/openbao/seal.key" "$W/m2/got"
check "nothing of them is in the store or the log" eval '! grep -raqF "test value of" /var/lib/kermanich "$W/core.log"'
check "the token gives nothing any more" eval '! k member accept m2 "$c"; sleep 1; [ -z "$(k member list | grep "asks to join")" ]'

say "== a stolen token"
token=$(k member add m3 --json | python3 -Ic 'import json,sys; print(json.load(sys.stdin)["token"])')
asks thief "$token"; check "the thief sees a code" until_ok 20 has_code thief
asks m3 "$token"
check "the real machine is told" until_ok 20 grep -q "two machines" "$W/m3/log"
check "and the thief has to stop" until_ok 20 asked thief 101
check "its code opens nothing" eval '! k member accept m3 "$(code thief)"'
check "neither has keys" [ ! -e "$W/thief/got" -a ! -e "$W/m3/got" ]

say "== the core starts again between the code and the keys"
token=$(k member add m3 --json | python3 -Ic 'import json,sys; print(json.load(sys.stdin)["token"])')
rm -rf "$W/m3"; asks m3 "$token"; until_ok 20 has_code m3
kill -9 $CORE; wait $CORE 2>/dev/null; core
c=$(code m3)
check "the code is still good" until_ok 60 eval 'k member accept m3 "$c"'
check "and the machine gets its keys" until_ok 10 asked m3 0
[ $FAILED = 0 ] || { tail -20 "$W/core.log"; cat "$W/p.screen"; tail -5 "$W"/*/log; }
kill $CORE
say "failed steps: $FAILED"; exit $FAILED
