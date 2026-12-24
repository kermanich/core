#!/bin/bash
# Members and a machine that only runs programs join as a person does it: one command, one code. What a thief of a
# token gets. The lead goes from member to member. A plain machine becomes a member, and a member a plain machine. What a person sees before they call a
# machine dead. Runs on the host of the virtual machines:
#   join.sh <folder with the Linux programs>
# VMs are clones of `kerm-base`, with 2 GiB each. `NAME` is the beginning of their names.
# KEEP=1 leaves them behind, with the test programs of the agent if the folder has them (`node/tests/vm.sh`).
set -uo pipefail
OUT=$1 NAME=${NAME:-kerm-join} FAILED=0 LAST=$(mktemp)
vm() { echo "$NAME-$1"; }
on() { local i=$1; shift; limactl shell --workdir / "$(vm "$i")" -- sudo bash -c "$*" 2> >(grep --line-buffered -v 'level=' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" > "$LAST" 2>&1; do [ $SECONDS -lt $end ] || { tail -3 "$LAST"; return 1; }; sleep 2; done; }
json() { python3 -Ic "import json,sys; d=json.load(sys.stdin); print($1)"; }
FROM=1
members() { on $FROM 'kermanich member list --json' | json '*[m["name"] for m in d]'; }
votes() { on $FROM 'kermanich member list --json' | json 'sum(m["votes"] for m in d)'; }
state() { on $FROM 'kermanich node list --json' | json "next((n['state'] for n in d if n['name']=='$1'), '')"; }
is() { local want=$1; shift; [ "$("$@")" = "$want" ]; }

terminal() { cat <<'P'
# Runs a command in a terminal: what it shows goes to a file, and what comes through a pipe is typed.
import os, pty, select, sys
pid, tty = pty.fork()
if pid == 0:
    os.execvp(sys.argv[1], sys.argv[1:])
keys, screen = os.open("/root/keys", os.O_RDWR), open("/root/screen", "ab", 0)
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
code = os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])
open("/root/ended", "w").write(str(code))
P
}
# ---- a person at a terminal ----
# sits <command>: runs it in a terminal. Its screen is /root/screen, and what is written to /root/keys is typed.
sits() {
    AT=${WHERE:-1}
    on $AT 'rm -f /root/screen /root/keys /root/ended; mkfifo /root/keys; : > /root/screen'
    on $AT "systemd-run --quiet --collect --unit person-\$RANDOM python3 -I /root/terminal.py $*"
}
screen() { on $AT 'cat /root/screen'; }
shows() { screen | grep -qF -- "$1"; }
types() { on $AT "echo '$1' > /root/keys"; }
ended() { [ "$(on $AT 'cat /root/ended 2>/dev/null')" = "$1" ]; }
# code I: what the screen of machine I shows
code() { on "$1" "sed -n 's/.*The code of this machine: \([0-9A-Z-]*\).*/\1/p' /root/setup.log | tail -1"; }
has_code() { [ -n "$(code "$1")" ]; }
# setup I <command>: in the background, as `member add` printed it. Only the programs come from a folder.
setup() {
    local i=$1; shift
    on "$i" "rm -f /root/setup.end; systemd-run --quiet --collect --unit setup-\$RANDOM bash -c '/root/from/$* --from /root/from >/root/setup.log 2>&1; echo \$? > /root/setup.end'"
}
setup_ended() { [ "$(on "$1" 'cat /root/setup.end 2>/dev/null')" = "$2" ]; }

for i in 1 2 3 4; do
    limactl delete -f "$(vm $i)" 2>/dev/null
    limactl --tty=false clone kerm-base "$(vm $i)" --memory 2 --cpus 2 --network lima:user-v2 >/dev/null || exit 1
done
${KERM_VM_START:-limactl --tty=false start} $(for i in 1 2 3 4; do vm $i; done) >/dev/null || exit 1
for i in 1 2 3 4; do
    on $i "set -e
hostnamectl set-hostname m$i; echo '127.0.1.1 m$i' >> /etc/hosts
d=/etc/systemd/network/10-netplan-eth0.network.d; mkdir -p \$d; printf '[Network]\nAddress=10.77.0.$i/24\n' > \$d/address.conf
networkctl reload; networkctl reconfigure eth0
mkdir -p /root/from" || exit 1
    # Through the shell, so that the folder does not have to be mounted in the machines.
    (cd "$OUT" && tar -c kermanich* $([ -z "${KEEP:-}" ] || ls | grep '^node-test-')) | on $i 'tar -x --no-same-owner -C /root/from && /root/from/kermanich upgrade pack /root/from' || exit 1
done
AT=1
for i in 1 2; do on $i 'cat > /root/terminal.py' < <(terminal); done

first() { on 1 "/root/from/kermanich setup --from /root/from --installation e2e $1 >/root/setup.log 2>&1 || { tail -5 /root/setup.log; false; }"; }
check "setup of one machine alone" first ""
check "it takes no others without an address, and says so" eval '{ on 1 "kermanich member add m2 --json 2>&1" || true; } | grep -q "setup --address"'
check "it gets an address" first "--address 10.77.0.1"
# At once: the store knew this machine as `local` a moment ago, and a token without a member helps nobody.

say "== one command and one code"
sits kermanich member add m2
check "it prints the command for the new machine" until_ok 20 shows "sudo kermanich setup --join kc1."
command=$(screen | grep -o 'kermanich setup --join kc1[^[:space:]]*')
setup 2 "$command"
check "the new machine shows a code" until_ok 600 has_code 2
check "the first one asks for it, and says who asks" until_ok 20 shows "m2 asks to join as 10.77.0.2:14611"
c=$(code 2)
check "and does not show it" eval '! shows "$c"'
check "nor does the list" eval 'on 1 "kermanich member list" | grep -q "m2: asks to join" && ! on 1 "kermanich member list" | grep -qF "$c"'
types 0000-0000-0000-0000
check "a wrong code lets nobody in" until_ok 20 shows "not the code of the machine that asks"
check "and the new machine has no keys" on 2 '[ ! -e /etc/openbao/seal.key ] && [ ! -e /var/lib/kermanich/state.key ]'
types "$(echo "$c" | tr 'A-Z-' 'a-z ')"
check "the right one, in small letters, is taken" until_ok 120 ended 0
check "setup ends well" until_ok 400 setup_ended 2 0
check "it is a member" until_ok 120 is "m1 m2" members
check "and a machine that runs programs, without another question" until_ok 120 is ready state m2
check "no key lies around" on 2 '[ ! -e /etc/kermanich/joining.key ] && ! ls /root/*kit* 2>/dev/null'
same() { [ -n "$(on 1 "sha256sum < $1")" ] && [ "$(on 1 "sha256sum < $1")" = "$(on "$2" "sha256sum < $1")" ]; }
for f in /etc/openbao/seal.key /etc/openbao/members.key /var/lib/kermanich/state.key /var/lib/kermanich-courier/login.key; do
    check "$f is the same" same $f 2
done
may() { on "$1" 'stat -c "%U %G %a" /etc/openbao/seal.key /etc/openbao/members.key /var/lib/kermanich/state.key /var/lib/kermanich-courier/login.key'; }
may 1; may 2
check "who may read them is the same" [ "$(may 1)" = "$(may 2)" ]
check "and that is only the program that needs it" [ "$(may 2 | grep -c '00$')" = 4 ]

say "== a stolen token"
token=$(on 1 'kermanich member add m3 --json' | json 'd["token"]')
setup 4 "kermanich setup --join $token"
check "the thief is first, and sees its own code" until_ok 600 has_code 4
setup 3 "kermanich setup --join $token"
check "the real machine is told of it" until_ok 600 eval 'on 3 "cat /root/setup.log" | grep -q "two machines have used this token"'
check "its setup ends with a fault" until_ok 20 setup_ended 3 1
check "so does the one of the thief" until_ok 60 setup_ended 4 1
check "the code of the thief opens nothing now" eval '! on 1 "kermanich member accept m3 $(code 4)" >/dev/null 2>&1'
check "the thief has no keys" on 4 '[ ! -e /etc/openbao/seal.key ] && [ ! -e /var/lib/kermanich/state.key ]'
check "and is no member" is "m1 m2" members

say "== the same machine again, without a terminal"
token=$(on 1 'kermanich member add m3 --json' | json 'd["token"]')
on 3 ': > /root/setup.log'
setup 3 "kermanich setup --join $token"
check "it shows a code" until_ok 600 has_code 3
check "somebody who is not root cannot give the keys" eval '! on 1 "sudo -u nobody kermanich member accept m3 $(code 3)" >/dev/null 2>&1'
check "root gives them" on 1 "kermanich member accept m3 $(code 3)"
check "setup ends well" until_ok 400 setup_ended 3 0
check "three members, in the order of their names" until_ok 120 is "m1 m2 m3" members
check "all three vote" until_ok 180 is 3 votes
on 1 'kermanich member list'
check "the machine is ready" until_ok 120 is ready state m3

say "== the lead goes where it is told, while all three take orders"
leads() { on ${1:-1} 'kermanich member list --json' | json 'next((m["name"] for m in d if m["leads"]), "")'; }
to() { on "$1" "kermanich member hand-over --to $2 ${3:-}"; }
# Each machine changes a label of its own as fast as the command goes, and notes what was confirmed and when.
for i in 1 2 3; do
    on $i 'cat > /root/orders.sh' <<'O'
n=0
while n=$((n + 1)); do
    if timeout 20 kermanich node label "$(hostname)" n=$n >/dev/null 2>/root/fault; then r=ok; else r="fault $(head -1 /root/fault)"; fi
    echo "$(date +%s%3N) $n $r" >> /root/orders
done
O
    on $i 'rm -f /root/orders; systemd-run --quiet --collect --unit orders bash /root/orders.sh'
done
# The last confirmed one, the longest time between two in ms, how many, and the faults.
orders() { on $1 'cat /root/orders' | python3 -Ic 'import sys
l = [x.split(None, 3) for x in sys.stdin]
ok = [(int(x[0]), int(x[1])) for x in l if x[2] == "ok"]
bad = [x[3].strip() for x in l if x[2] != "ok"]
print(ok[-1][1], max(b[0] - a[0] for a, b in zip(ok, ok[1:])), len(ok), len(bad), *sorted(set(bad)))'; }
label() { on 1 'kermanich node list --json' | json "next(n['labels']['n'] for n in d if n['name']=='$1')"; }
all_say() { is $1 leads 1 && is $1 leads 2 && is $1 leads 3; }
sleep 3
a=$(leads); case $a in m1) b=m2 c=m3 ;; m2) b=m3 c=m1 ;; *) b=m1 c=m2 ;; esac
i=0 was=$a
for next in $b $c $a $c $b $a; do
    i=$((i % 3 + 1))
    check "a plan, asked on m$i: from $was to $next" eval 'to $i $next --plan | grep "^$next can take the lead over from $was"'
    check "it changed nothing" is $was leads $i
    check "$next leads, as told on m$i" eval 'to $i $next | grep -x "$next leads now. Before it was $was"'
    check "all three say so" all_say $next
    check "once more there is nothing to do" eval 'to $i $next | grep "^$next leads already"'
    was=$next; sleep 3
done
for i in 1 2 3; do on $i 'systemctl stop orders'; done
for i in 1 2 3; do
    read -r last gap good bad why < <(orders $i)
    say "      m$i: $good orders confirmed, $bad with a fault ($why), at most $gap ms between two"
    check "on m$i never 5 s without a confirmed order" [ "$gap" -lt 5000 ]
    # The one that was on its way at the end may have been done too.
    check "the last confirmed one is there" [ "$(label m$i)" -ge "$last" ]
done
other=$([ $was = m3 ] && echo m2 || echo m3)
on ${other#m} 'systemctl stop kermanich-core'; sleep 5
check "a member whose core is off does not get it, and the reason is named" eval '! to ${was#m} $other > "$LAST" 2>&1 && grep "$other does not answer" "$LAST"'
check "$was still leads" is $was leads ${was#m}
on ${other#m} 'systemctl start kermanich-core'
check "all three are up to date" until_ok 120 eval '[ "$(on 1 "kermanich member list" | grep -c "up to date")" = 3 ]'
# What comes next is written for m1.
[ $was = m1 ] || check "m1 leads" until_ok 30 to 1 m1

say "== a machine that only runs programs"
sits kermanich node add m4
check "it prints one command here too" until_ok 20 shows "sudo kermanich setup --join kj1."
command=$(screen | grep -o 'kermanich setup --join kj1[^[:space:]]*')
on 4 'rm -rf /root/setup.log /root/setup.end /var/lib/kermanich* /etc/kermanich /etc/openbao /var/lib/openbao'
setup 4 "$command"
check "the new machine shows a code" until_ok 600 has_code 4
check "the first one asks for it" until_ok 20 shows "m4 asks to join"
check "the list does not show it" eval '! on 1 "kermanich node list" | grep -qF "$(code 4)"'
types 0000-0000-0000-0000
check "a wrong code lets nobody in" until_ok 20 shows "not the code of the machine that asks"
types "$(code 4)"
check "the right one is taken" until_ok 60 ended 0
check "setup ends well" until_ok 120 setup_ended 4 0
check "the machine is ready" until_ok 120 is ready state m4
check "it has no store, no secrets and no keys of the installation" on 4 '[ ! -e /etc/openbao ] && [ ! -e /var/lib/kermanich ] && [ ! -e /usr/local/lib/kermanich/kermanich-core ] && ! systemctl is-active -q openbao'
setup 4 "$command"
check "the same command again changes nothing" until_ok 120 setup_ended 4 0
upgrade_sees() { on 1 "cat /root/.ssh/id_ed25519.pub" >/dev/null 2>&1 || on 1 'mkdir -p -m 700 /root/.ssh; ssh-keygen -q -t ed25519 -N "" -f /root/.ssh/id_ed25519'
    local k i; k=$(on 1 'cat /root/.ssh/id_ed25519.pub'); for i in 1 2 3 4; do on $i "mkdir -p -m 700 /root/.ssh; grep -qF '$k' /root/.ssh/authorized_keys 2>/dev/null || echo '$k' >> /root/.ssh/authorized_keys"; done
    on 1 'kermanich upgrade --plan --from /root/from --unsigned --ssh "ssh -o StrictHostKeyChecking=accept-new" --at m2=10.77.0.2 --at m3=10.77.0.3 --at m4=10.77.0.4' > /tmp/upgrade.$$ 2>&1; local r=$?
    cat /tmp/upgrade.$$; grep -q m4 /tmp/upgrade.$$ && [ $r = 0 ]; }
check "kermanich upgrade knows it" upgrade_sees

say "== it becomes a member, and m3 stops being one"
id=$(on 1 'kermanich node list --json' | json 'next(n["id"] for n in d if n["name"]=="m4")')
token=$(on 1 'kermanich member add m4 --json' | json 'd["token"]')
setup 4 "kermanich setup --join $token"
check "it shows a code" until_ok 600 has_code 4
check "root gives the keys" until_ok 30 on 1 "kermanich member accept m4 $(code 4)"
check "setup ends well" until_ok 400 setup_ended 4 0
check "four members" until_ok 120 is "m1 m2 m3 m4" members
check "it is the same machine as before" [ "$(on 1 'kermanich node list --json' | json 'next(n["id"] for n in d if n["name"]=="m4")')" = "$id" ]
check "ready" until_ok 120 is ready state m4
check "without a terminal nobody leaves" eval '! on 3 "kermanich member leave </dev/null" >/dev/null 2>&1'
check "m3 still has its store" on 3 '[ -e /etc/openbao/seal.key ]'
check "m3 leaves" until_ok 200 on 3 'kermanich member leave --yes'
check "three members" until_ok 60 is "m1 m2 m4" members
check "all three vote" until_ok 180 is 3 votes
check "m3 has no key and no store any more" on 3 '[ -z "$(ls -A /etc/openbao)" ] && [ -z "$(ls -A /var/lib/kermanich)" ] && [ ! -e /etc/kermanich/installation.yaml ] && ! systemctl is-active -q kermanich-core'
check "and goes on as a machine" until_ok 120 is ready state m3

say "== the first machine leaves too, with the lead"
token=$(on 1 'kermanich member add m3 --json' | json 'd["token"]')
setup 3 "kermanich setup --join $token"
check "m3 comes back" until_ok 600 has_code 3
check "with a code" until_ok 30 on 1 "kermanich member accept m3 $(code 3)"
check "setup ends well" until_ok 400 setup_ended 3 0
check "four members" until_ok 120 is "m1 m2 m3 m4" members
check "it does not leave while it has the recovery file" eval '! on 1 "kermanich member leave --yes" >/dev/null 2>&1'
on 1 'rm /etc/kermanich/recovery/recovery.txt'
[ "$(leads 1)" = m1 ] || to 1 m1 >/dev/null 2>&1
check "m1 leads until then" until_ok 30 is m1 leads 1
check "m1 leaves" until_ok 200 on 1 'kermanich member leave --yes'
FROM=2
check "three members" until_ok 60 is "m2 m3 m4" members
check "m1 goes on as a machine" until_ok 120 is ready state m1
check "the installation takes orders" until_ok 60 on 2 'kermanich node label m1 test=1'

say "== the store of m4 is lost with its disk, and m4 comes back on the same machine"
token=$(on 2 'kermanich member add m1 --json' | json 'd["token"]')
setup 1 "kermanich setup --join $token"
until_ok 600 has_code 1; on 2 "kermanich member accept m1 $(code 1)" >/dev/null
check "a fourth member, so that one may go" until_ok 400 setup_ended 1 0
until_ok 120 is "m1 m2 m3 m4" members
on 4 'systemctl stop kermanich-ui kermanich-core openbao; rm -rf /var/lib/kermanich/*'
sleep 4
check "nobody else may go meanwhile, and the reason is named" eval '! on 2 "kermanich member retire m3" > "$LAST" 2>&1 && grep "m3 is still a member. m4 votes and is silent" "$LAST"'
check "four members" is "m1 m2 m3 m4" members
check "it is retired by the others" until_ok 60 on 2 'kermanich member retire m4'
token=$(on 2 'kermanich member add m4 --json' | json 'd["token"]')
setup 4 "kermanich setup --join $token"
check "the same command makes it a new member" until_ok 600 has_code 4
check "with a code" until_ok 30 on 2 "kermanich member accept m4 $(code 4)"
check "setup ends well" until_ok 400 setup_ended 4 0
check "four members" until_ok 120 is "m1 m2 m3 m4" members
check "and the same machine as before" [ "$(on 2 'kermanich node list --json' | json 'next(n["id"] for n in d if n["name"]=="m4")')" = "$id" ]
check "a member that is one is left alone" on 4 "/root/from/kermanich setup --from /root/from --join $token >/root/again.log 2>&1 || { tail -5 /root/again.log; false; }"

say "== a member is dead"
limactl stop -f "$(vm 3)" >/dev/null 2>&1
check "nobody calls a machine dead without a terminal and without --boot" eval '! on 2 "kermanich node confirm-dead m3 </dev/null" >/dev/null 2>&1'
check "it is lost or silent" until_ok 120 eval '[[ $(state m3) =~ ^(silent|lost)$ ]]'
WHERE=2 sits kermanich node confirm-dead m3
check "a person sees its last boot" until_ok 20 shows "last boot:"
check "and is warned, because it was heard a short time ago" until_ok 5 shows "WARNING: it was heard"
types m2
check "another name does nothing" until_ok 20 shows "this is not its name"
check "it is not dead" eval '[[ $(state m3) =~ ^(silent|lost)$ ]]'
WHERE=2 sits kermanich node confirm-dead m3
until_ok 20 shows "Type its name"; types m3
until_ok 20 shows "How do you know?"; types "I pulled the plug"
check "its own name does" until_ok 20 ended 0
check "it is dead" until_ok 20 is dead state m3
say "== only one of the members is left"
on 2 'mkdir -p /root/files; cat > /root/files/target.yaml' <<'Y'
target: 01kczr4m7n2q9t5v8w3x6y1z0b
installation: e2e
namespace: /e2e
Y
on 2 'cat > /root/files/all.yaml' <<'Y'
kind: Secret
name: probe
spec:
  source: {import: {keys: [word]}}
  access:
    - {to: Service/reader}
Y
secret() { on 2 "echo $1 | kermanich secret set Secret/probe -n /e2e --key word" | grep "has version $2$"; }
check "files are applied on m2" until_ok 60 on 2 'kermanich apply /root/files </dev/null'
check "and take a secret" until_ok 60 secret before 1
check "m2 does not go on alone while others answer" eval '! on 2 "kermanich member alone --yes" >/dev/null 2>&1'
check "and has not stopped for that" on 2 'systemctl is-active -q kermanich-core openbao'
say "-- the secrets of a member count as well"
all_well() { [ "$(on 2 'kermanich member list' | grep -c 'up to date')" = "$1" ]; }
# The dead one still has a vote in both, so with m2 off as well OpenBao would have no majority.
check "the dead one is taken out" until_ok 60 on 2 'kermanich member retire m3'
check "all three have all secrets, and vote" until_ok 120 eval 'all_well 3 && [ "$(on 2 "kermanich member list" | grep -cE "^m[0-9] +(votes|leads) ")" = 3 ]'
for n in $(seq 12); do [ "$(leads 2)" != m2 ] && break; on 2 'kermanich member hand-over' >/dev/null 2>&1; sleep 5; done
check "m2 does not lead" eval '[ -n "$(leads 2)" ] && [ "$(leads 2)" != m2 ]'
on 2 'systemctl stop kermanich-courier openbao'
check "the list says that the OpenBao of m2 is silent" until_ok 30 on 2 'kermanich member list | grep "^m2 .*OpenBao: silent"'
check "so nobody else may go, and the reason is named" eval '! on 2 "kermanich member retire m4" > "$LAST" 2>&1 && grep "may not have all secrets: m2 (OpenBao: silent)" "$LAST"'
check "a secret that m2 does not get" until_ok 60 secret missed 2
for i in 1 4; do limactl stop -f "$(vm $i)" >/dev/null 2>&1; done
on 2 'systemctl start openbao kermanich-courier'
before() { on 2 'cat /var/lib/kermanich/member | sha256sum; ls -d /var/lib/kermanich/before-* /var/lib/openbao/before-* /var/lib/kermanich/trial-* /var/lib/openbao/trial-* 2>/dev/null'; }
was=$(before)
check "m2 does not go on alone without it, and names it" eval '! on 2 "kermanich member alone --yes" > "$LAST" 2>&1 && grep "nothing was changed.*Secret/probe version 2" "$LAST"'
check "nothing was changed" is "$was" before
check "and its services run again" until_ok 30 on 2 'systemctl is-active -q openbao kermanich-courier kermanich-core'
say "-- one that has the secret comes back"
${KERM_VM_START:-limactl --tty=false start} "$(vm 4)" >/dev/null
check "then m2 gets it" until_ok 180 all_well 2
limactl stop -f "$(vm 4)" >/dev/null 2>&1
check "without the others nothing can be changed" eval '! on 2 "timeout 20 kermanich node label m2 test=2" >/dev/null 2>&1'
check "status says it, with the last record" until_ok 30 on 2 'kermanich status | grep "no core leads: more than half of the members are missing.*The last record here is [0-9]*-[0-9]"'
check "doctor says it too" eval 'on 2 "kermanich doctor" > "$LAST" 2>&1; grep "^problem *members: none of them leads" "$LAST"'
check "without a terminal nobody does it" eval '! on 2 "kermanich member alone </dev/null" >/dev/null 2>&1'
WHERE=2 sits kermanich member alone
until_ok 30 shows "Type m2 to go on"; types m2
check "it goes on alone" until_ok 200 ended 0
# The files of the audit log get a day when it is over. Until then only the command can say that it was written down.
check "and it is in the audit log" eval '! shows "the audit log does not have it"'
check "it is the only member" until_ok 30 is m2 members
check "the store takes changes" until_ok 60 on 2 'kermanich node label m2 test=2'
# Three of four are silent together, so nothing moves until a person says that they are dead, as the text above says.
dead() {
    local boot; boot=$(on 2 'kermanich node list --json' | json "next(n['boot'] for n in d if n['name']=='$1')")
    [[ $(state "$1") =~ ^(silent|lost)$ ]] && on 2 "kermanich node confirm-dead $1 --boot '$boot' --why 'switched off for good'"
}
for m in m1 m4; do check "$m is called dead" until_ok 120 dead $m; done
on 2 'cat >> /root/files/all.yaml' <<'Y'
---
kind: Service
name: reader
spec:
  copies: 1
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        user: 1000
        command: [sh, -c]
        args: ['echo "the word is $(cat /secret/word)"; exec sleep 100000']
        resources: {cpu: 50m, memory: 16Mi}
  uses:
    - {ref: Secret/probe, at: /secret}
Y
check "and files" until_ok 60 on 2 'kermanich apply /root/files </dev/null'
check "a program gets the secret that m2 had missed" until_ok 120 on 2 'kermanich logs Service/reader -n /e2e | grep -qx "the word is missed"'
check "and a new secret is taken" until_ok 120 secret after 3
check "a copy of both is there" on 2 'ls -d /var/lib/kermanich/before-*/log /var/lib/openbao/before-*/raft'
say "failed steps: $FAILED"
[ $FAILED = 0 ] || { screen; for i in 2 3 4; do on $i 'tail -5 /root/setup.log' 2>/dev/null; done; }
[ -n "${KEEP:-}" ] || for i in 1 2 3 4; do limactl delete -f "$(vm $i)" >/dev/null 2>&1; done
exit $FAILED
