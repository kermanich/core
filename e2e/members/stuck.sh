#!/bin/bash
# Members that never got the store. Release 1 has this fault: the first machine began without an address and got one
# later, and whoever joined after that has nothing. This upgrades such installations as a person does it:
#   stuck.sh <folder with the Linux programs and kerm-e2e> <folder with the programs of release 1> [<folder like the first>]
# One group of machines after the other: m1, m2, m3 with two such members; m4, m5 with one; m6, m7, m8 without the
# fault. Each is broken off half-way, goes back, and then goes to its end. With the third folder its `kermanich` tries
# first, to show what it does. ONLY="2 3" runs only these groups.
# VMs are clones of `kerm-base` with 2 GiB each. `NAME` is the beginning of their names. KEEP=1 leaves them. Otherwise they go at the end,
# also when it fails or is stopped.
set -uo pipefail
OUT=$(cd "${1:?folder with the programs}" && pwd) OLD=$(cd "${2:?folder with release 1}" && pwd) FIRST=${3:-}
NAME=${NAME:-kerm-stuck} FAILED=0 LAST=$(mktemp) ALL="1 2 3 4 5 6 7 8" A=1
vm() { echo "$NAME-$1"; }
on() { local i=$1; shift; limactl shell --workdir / "$(vm "$i")" -- sudo bash -c "$*" 2> >(grep -v 'level=' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" > "$LAST" 2>&1; do [ $SECONDS -lt $end ] || { tail -3 "$LAST"; return 1; }; sleep 2; done; }
json() { python3 -Ic "import json,sys; d=json.load(sys.stdin); print($1)"; }
is() { local want=$1; shift; [ "$("$@")" = "$want" ]; }
quiet() { local i=$1; shift; on $i "{ $*; } >/root/said 2>&1 || { tail -12 /root/said; false; }"; }
members() { on $A 'kermanich member list --json' | json "$1"; }
votes() { members 'sum(m["votes"] for m in d)'; }
unheard() { members '*sorted(m["name"] for m in d if not m["applied"])'; }
ready() { on $A 'kermanich node list --json' | json 'sum(n["state"]=="ready" for n in d)'; }
programs() { on $1 'cd /usr/local/lib/kermanich && cat kermanich-core kermanich-node | sha256sum'; }
accept() {
    local f end=$((SECONDS + 300))
    while [ $SECONDS -lt $end ]; do
        f=$(on $A 'kermanich node list --json' | json "next((n['fingerprint'] for n in d if n['name']=='$1' and n['state']=='joining'), '')" 2>/dev/null)
        [ -n "$f" ] && on $A "kermanich node accept $1 '$f'" && return 0
        sleep 2
    done; return 1
}
end() { say "failed steps: $FAILED"; exit $((FAILED > 0)); }
clean() {
    trap '' INT TERM HUP EXIT
    kill $(jobs -p) 2>/dev/null
    rm -f "$LAST"
    [ -n "${KEEP:-}" ] || for i in $ALL; do limactl delete -f "$(vm $i)" >/dev/null 2>&1; done
}
trap clean EXIT
trap 'say "stopped"; exit 143' TERM HUP
trap 'say "stopped"; exit 130' INT

machines() {
    local i
    for i in "$@"; do
        limactl delete -f "$(vm $i)" >/dev/null 2>&1
        limactl --tty=false clone kerm-base "$(vm $i)" --memory 2 --cpus 2 --network lima:user-v2 >/dev/null || exit 1
    done
    ${KERM_VM_START:-limactl --tty=false start} $(for i in "$@"; do vm $i; done) >/dev/null || exit 1
    # Machines of another test with the same addresses would make everything here worthless.
    local there
    there=$(on $1 'ip address add 10.77.0.250/24 dev eth0; for n in $(seq 9); do ping -c 2 -W 1 -q 10.77.0.$n >/dev/null 2>&1 & done; wait; ip neigh show dev eth0 | grep "^10\.77\.0\..*lladdr"; ip address del 10.77.0.250/24 dev eth0')
    [ -z "$there" ] || { say "FAIL  somebody has our addresses already: $there"; FAILED=$((FAILED + 1)); end; }
    say "nobody answers on 10.77.0.1 to .9"
    for i in "$@"; do
        on $i "set -e
hostnamectl set-hostname m$i; echo '127.0.1.1 m$i' >> /etc/hosts
d=/etc/systemd/network/10-netplan-eth0.network.d; mkdir -p \$d; printf '[Network]\nAddress=10.77.0.$i/24\n' > \$d/address.conf
networkctl reload; networkctl reconfigure eth0
mkdir -p /root/from /root/old /root/first /etc/kermanich
printf 'plainHttpRegistries: [\"127.0.0.1:5555\"]\naddress: 10.77.0.$i\n' > /etc/kermanich/node.yaml" || exit 1
        (cd "$OUT" && tar -c kermanich* kerm-e2e) | on $i 'tar -x --no-same-owner -C /root/from' || exit 1
        (cd "$OLD" && tar -c kermanich*) | on $i 'tar -x --no-same-owner -C /root/old' || exit 1
        [ -z "$FIRST" ] || (cd "$FIRST" && tar -c kermanich) | on $i 'cp /root/from/kermanich* /root/first/; tar -x --no-same-owner -C /root/first; /root/first/kermanich upgrade pack /root/first >/dev/null' || exit 1
        on $i "set -e
mv /root/from/kerm-e2e /usr/local/bin/
printf '[Service]\nExecStart=/usr/local/bin/kerm-e2e registry\nRestart=always\n[Install]\nWantedBy=multi-user.target\n' > /etc/systemd/system/test-registry.service
systemctl daemon-reload; systemctl enable --now test-registry 2>/dev/null
/root/from/kermanich upgrade pack /root/from >/dev/null" || exit 1
    done
}
off() { [ -n "${KEEP:-}" ] || for i in "$@"; do limactl delete -f "$(vm $i)" >/dev/null 2>&1; done; }

# begins <first machine> <the others>: release 1 without an address, then with one, then the others join.
# HEALTHY=1: with the address from the beginning.
begins() {
    machines "$@"
    A=$1; shift
    local i a token n=$(($# + 1)) before=$FAILED
    on $A 'mkdir -p -m 700 /root/.ssh; ssh-keygen -q -t ed25519 -N "" -f /root/.ssh/id_ed25519'
    a=$(on $A 'cat /root/.ssh/id_ed25519.pub')
    for i in $A "$@"; do on $i "mkdir -p -m 700 /root/.ssh; echo '$a' >> /root/.ssh/authorized_keys"; done
    [ -n "${HEALTHY:-}" ] || check "release 1 is set up without an address" quiet $A "/root/old/kermanich setup --from /root/old --installation e2e"
    check "it has an address" quiet $A "/root/old/kermanich setup --from /root/old --installation e2e --address 10.77.0.$A"
    # Release 1 has another fault here: a token made in the first seconds names no member, and then setup of the next
    # machine ends with "OpenBao is empty". That one is seen at once, and is not what this is about.
    check "the store knows the address" until_ok 60 is "m$A 10.77.0.$A:14611" members '*[m["name"]+" "+m["address"] for m in d]'
    sleep 5
    for i in "$@"; do
        until_ok 60 on $A "kermanich member add m$i --json > /root/token" || { say "FAIL  no token for m$i"; end; }
        token=$(on $A 'cat /root/token; rm /root/token' | json 'd["token"]')
        # The keys go from one test machine to the other and are written nowhere here.
        on $A 'rm -f /root/kit; kermanich member kit /root/kit >/dev/null && cat /root/kit && rm /root/kit' | on $i 'umask 077; cat > /root/kit'
        accept m$i & a=$!
        on $i "timeout 400 /root/old/kermanich setup --from /root/old --address 10.77.0.$i --kit /root/kit --member $token >/root/setup.log 2>&1; r=\$?; rm -f /root/kit; tail -12 /root/setup.log; echo \"setup of m$i ends with \$r\""
        kill $a 2>/dev/null; wait $a 2>/dev/null
    done
    until_ok 60 is $n members 'len(d)'
    sleep 20
    on $A 'kermanich member list'
    # Otherwise the rest says nothing.
    if [ -n "${HEALTHY:-}" ]; then
        check "all have the store and vote" until_ok 120 is $n votes
    else
        check "they have nothing of the store, and no vote" is "$(for i in "$@"; do echo m$i; done | xargs)" unheard
        check "only the first one votes" is 1 votes
    fi
    [ $FAILED = $before ] || end
    check "all machines are ready" until_ok 120 is $n ready
    # Release 1 applies only what lies in a Git repository.
    on $A '{ command -v git || { apt-get -qq update; apt-get -o DPkg::Lock::Timeout=300 -qqy install git; }; } >/dev/null 2>&1; mkdir -p /root/repo/targets/dev; git init -q -b main /root/repo'
    on $A 'cat > /root/repo/targets/dev/target.yaml' <<'Y'
target: 01kczr4m7n2q9t5v8w3x6y1z0b
installation: e2e
namespace: /e2e
Y
    on $A 'cat > /root/repo/targets/dev/all.yaml; cd /root/repo; sed -i "s|IMAGE|$(kerm-e2e image)|" targets/dev/all.yaml; git add -A; git -c user.name=e2e -c user.email=e2e@example.invalid commit -qm first' <<Y
kind: Service
name: web
spec:
  copies: $n
  pod:
    containers:
      main:
        image: IMAGE
        args: [serve]
        ports: {http: 8080}
        resources: {cpu: 50m, memory: 32Mi}
        checks: {ready: {http: /ready, every: 1s}}
Y
    check "a program with $n copies" until_ok 60 on $A 'kermanich apply /root/repo/targets/dev </dev/null'
    copies() { on $A 'kermanich status --json; kermanich get Service/web -n /e2e'; }
    check "it runs" until_ok 200 settled; copies | tail -8
    AT=$(for i in "$@"; do echo "--at m$i=10.77.0.$i"; done | xargs)
}
settled() { on $A 'kermanich status --json' | grep -q '"settled": *true'; }
# upgrade <folder> <more>. The new programs want a good backup first, which is not what this is about.
upgrade() { local f=$1 b=; shift; [ $f != /root/from ] || b=--without-backup=test; on $A "$f/kermanich upgrade --from $f $b --unsigned --ssh 'ssh -o StrictHostKeyChecking=accept-new' $AT $* >/root/said 2>&1"; }
have() { local from=$1 i want; shift; want=$(cat "$from/kermanich-core" "$from/kermanich-node" | sha256sum); for i in "$@"; do [ "$(programs $i)" = "$want" ] || { echo "m$i has others"; return 1; }; done; }
as_it_was() { have "$OLD" "$@"; }
all_new() { have "$OUT" "$@"; }
# breaks_off <steps>: the upgrade begins, and is killed after so many steps, as by a person or a lost connection
breaks_off() {
    on $A ": > /root/said; systemd-run --quiet --collect --unit half bash -c 'exec /root/from/kermanich upgrade --from /root/from --without-backup=test --unsigned --yes --ssh \"ssh -o StrictHostKeyChecking=accept-new\" $AT > /root/said 2>&1'
for n in \$(seq 1500); do [ \$(grep -c '  in place' /root/said) -ge $1 ] && break; systemctl is-active -q half || break; sleep 0.2; done
systemctl kill -s KILL half; sleep 1; [ \$(grep -c '  in place' /root/said) = $1 ]"
}
# said: the last words of the last command, without the plan
said() { on $A "grep -A99 '^ *[0-9.]* s  \|^error\|^Error' /root/said | cut -c1-300"; }
steps() { on $A 'grep -oE "s  m[0-9]+(: [a-z]+| hands)" /root/said | cut -c4- | xargs -d "\n" | sed "s/ m/, m/g"'; }
back() { on $A "/root/from/kermanich upgrade back --yes --ssh 'ssh -o StrictHostKeyChecking=accept-new' $AT >/root/said 2>&1 || { tail -5 /root/said; false; }"; }
# half <steps> <machines>: there, back, and everything is as before
half() {
    local n=$1; shift
    check "the upgrade is broken off after $n of its steps" breaks_off $n
    said; say "      done: $(steps)"; on $A 'kermanich member list'
    check "\`upgrade back\` ends well" back
    said; say "      done: $(steps)"
    check "every machine has its old programs" as_it_was "$@"
    check "every copy of the program went on" went_on
    check "everything is settled" until_ok 120 settled
    check "it takes orders" until_ok 60 on $A "kermanich node label m$A half=$n"
    on $A 'kermanich member list'
}
went_on() { on $A 'cat /root/said' | python3 -Ic 'import re,sys; l=re.findall(r"(\d+) of (\d+) running copies went on", sys.stdin.read()); print(l); sys.exit(all(b == "0" for _, b in l) or any(a != b for a, b in l))'; }

first_tries() {
    [ -n "$FIRST" ] || return 0
    say "-- the first folder's command"
    if upgrade /root/first --yes --patience 60; then say "      it went through"; else say "      it ended with a fault"; fi
    on $A 'cat /root/said'; on $A 'kermanich member list'
}
goes_through() {
    check "the upgrade goes through" upgrade /root/from --yes
    said; say "      done: $(steps)"
    check "every copy of the program went on" went_on
    check "all have the new programs" all_new "$@"
    check "everything is settled" until_ok 120 settled
    on $A 'kermanich member list'
}
two_stuck() {
    say "== two members without the store"
    begins 1 2 3
    check "a backup can be set up on the first machine" quiet 1 "mkdir -p /root/backups; kermanich backup setup --to /root/backups --same-disk --key-file /root/recovery-key"
    check "\`backup now\` makes one there" quiet 1 "kermanich backup now"
    first_tries
    check "the first folder's command has replaced nothing" as_it_was 1 2 3
    upgrade /root/from --plan; on 1 'cat /root/said'
    check "the plan says who is no member yet, and to make a backup" on 1 'grep -q "NOT A MEMBER YET: m2, m3" /root/said && grep -q "kermanich backup now" /root/said'
    check "the plan has changed nothing" as_it_was 1 2 3
    say "-- one member without a vote has the new programs"
    half 1 1 2 3
    say "-- both have them"
    half 2 1 2 3
    say "-- to the end"
    goes_through 1 2 3
    check "all three vote" until_ok 60 is 3 votes
    check "from the end too there is a way back" back; said
    check "every machine has its old programs" as_it_was 1 2 3
    check "all three still vote" until_ok 60 is 3 votes
    check "and forward once more" upgrade /root/from --yes; said
    check "\`upgrade finish\` ends it" on 1 "/root/from/kermanich upgrade finish --yes --ssh 'ssh -o StrictHostKeyChecking=accept-new' $AT >/root/said 2>&1 || { tail -5 /root/said; false; }"; said
    say "-- now the first machine is lost"
    limactl stop -f "$(vm 1)" >/dev/null 2>&1; A=2
    check "the other two go on and take orders" until_ok 90 on 2 'kermanich node label m2 test=1'
    check "they know what was applied before" on 2 'kermanich get Service/web -n /e2e | grep -q web'
    off 1 2 3
}
one_stuck() {
    say "== two machines, and the second one is without the store"
    begins 4 5
    say "-- broken off after the first step"
    half 1 4 5
    first_tries
    if [ -n "$FIRST" ]; then
        say "-- and its way back"
        if on 4 "/root/first/kermanich upgrade back --yes --patience 60 --ssh 'ssh -o StrictHostKeyChecking=accept-new' $AT >/root/said 2>&1"; then say "      it went through"; else say "      it ended with a fault"; fi
        on 4 'cat /root/said'
        as_it_was 4 5 && say "      both have the old programs"
        first_tries
    fi
    say "-- to the end"
    goes_through 4 5
    check "m5 has the store now" until_ok 60 is "" unheard
    check "\`upgrade finish\` ends it" on 4 "/root/from/kermanich upgrade finish --yes --ssh 'ssh -o StrictHostKeyChecking=accept-new' $AT >/root/said 2>&1 || { tail -5 /root/said; false; }"; said
    off 4 5
}
ordinary() {
    local n order
    say "== three machines without the fault"
    HEALTHY=1 begins 6 7 8
    order() { grep -E '^ *[0-9]+\. ' | cut -c1-90; }
    if [ -n "$FIRST" ]; then
        upgrade /root/first --plan; order=$(on 6 'cat /root/said' | order)
        upgrade /root/from --plan; echo "$order"
        check "the order is the same as with the first folder's command" [ -n "$order" -a "$order" = "$(on 6 'cat /root/said' | order)" ]
    fi
    check "the plan names nobody who is no member" on 6 '! grep -q "NOT A MEMBER" /root/said'
    for n in 1 2 3 4 5; do half $n 6 7 8; done
    say "-- to the end"
    goes_through 6 7 8
    check "all three vote" until_ok 60 is 3 votes
    off 6 7 8
}
for g in ${ONLY:-1 2 3}; do case $g in 1) two_stuck ;; 2) one_stuck ;; 3) ordinary ;; esac; done
end
