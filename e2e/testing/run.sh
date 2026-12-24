#!/bin/bash
# An installation for tests, as a test engineer uses it (core/spec15-test-environments.md), on three virtual machines:
#   run.sh <folder with the Linux programs, and images.tar from release/hello.sh>
# m1 is set up with `--test`, m2 joins it, and m3 is a production installation. Then patches: laid, listed, covered, taken
# back, ended by their time, over a restart of the core. Then a capture of a program that counts on a disk. And what must not go: any of it on m3, and on m1 as soon as one
# of the places says something else.
# VMs are clones of `kerm-base`, with 2 GiB each. `NAME` is the beginning of their names. KEEP=1 leaves them behind.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) OUT=$(cd "${1:?folder with the programs}" && pwd) NAME=${NAME:-kerm-testing} FAILED=0
HELLO=$(tar -xOf "$OUT/images.tar" index.json | grep -o 'sha256:[0-9a-f]*') || { echo "no images.tar in $OUT: release/hello.sh makes it" >&2; exit 1; }
vm() { echo "$NAME-$1"; }
on() { local i=$1; shift; limactl shell --workdir / "$(vm "$i")" -- sudo bash -c "$*" 2> >(grep --line-buffered -v 'level=' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 2; done; }
json() { python3 -Ic "import json,sys; d=json.load(sys.stdin); print($1)"; }
# refused I <words> <command>: it ends with a fault that has these words
refused() { local i=$1 words=$2 o; shift 2; if o=$(on "$i" "$* 2>&1"); then echo "it worked: $o"; return 1; fi; grep -qF -- "$words" <<< "$o" || { echo "$o"; return 1; }; }
prints() { local i=$1 words=$2 o; shift 2; o=$(on "$i" "$* 2>&1"); grep -qF -- "$words" <<< "$o" || { echo "$o"; return 1; }; }
mode() { on "$1" 'kermanich status --json' | json 'd.get("mode") or ""'; }
is() { local want=$1 got; shift; got=$("$@"); [ "$got" = "$want" ] || { echo "it is \`$got\` and not \`$want\`"; return 1; }; }
copies() { on 1 'kermanich get Service/hello --json' | json 'd["spec"]["copies"]'; }
answers() { on 1 'curl -q -sS --fail -m 5 --resolve hello.example.com:80:127.0.0.1 http://hello.example.com/' | sed -n '1s/ from shop$//p'; }

# Twenty requests, so that a second copy with something else is met.
only() { local i; for i in $(seq 20); do is "$1" answers || return 1; done; }
both_serve() { is 2 copies && is 2 ready_copies; }
ready_copies() { on 1 'kermanich get Service/hello --json' | json 'd["status"]["ready"]'; }

for i in 1 2 3; do
    limactl delete -f "$(vm $i)" >/dev/null 2>&1
    limactl --tty=false clone kerm-base "$(vm $i)" --memory 2 --cpus 2 --network lima:user-v2 >/dev/null || exit 1
done
${KERM_VM_START:-limactl --tty=false start} $(for i in 1 2 3; do vm $i; done) >/dev/null || exit 1
for i in 1 2 3; do
    on $i "set -e
hostnamectl set-hostname m$i; echo '127.0.1.1 m$i' >> /etc/hosts
d=/etc/systemd/network/10-netplan-eth0.network.d; mkdir -p \$d; printf '[Network]\nAddress=10.77.0.$i/24\n' > \$d/address.conf
networkctl reload; networkctl reconfigure eth0; mkdir -p /root/from" || exit 1
    tar -C "$OUT" -c $(cd "$OUT" && ls -d kermanich* images.tar) | limactl shell --workdir / "$(vm $i)" -- sudo tar -C /root/from -x || exit 1
done
setup() { local i=$1; shift; on "$i" "/root/from/kermanich setup --from /root/from $* >/root/setup.log 2>&1 || { tail -5 /root/setup.log; false; }"; }

say "== the mode"
check "an installation for tests" setup 1 --installation lab --test --address 10.77.0.1
check "it says so" until_ok 60 is test mode 1
check "setup again, without the word, changes nothing" setup 1
check "it is still for tests" is test mode 1
check "a production installation" setup 3 --installation prod --address 10.77.0.3
check "it says nothing" until_ok 60 is "" mode 3
check "it does not become one for tests" refused 3 "stays one" /root/from/kermanich setup --from /root/from --test
check "it is still production" is "" mode 3

say "== a second machine"
token=$(on 1 'kermanich member add m2 --json' | json 'd["token"]')
on 2 "systemd-run --quiet --collect --unit joins bash -c '/root/from/kermanich setup --from /root/from --join $token >/root/setup.log 2>&1; echo \$? > /root/setup.end'"
code() { on 2 "sed -n 's/.*The code of this machine: \([0-9A-Z-]*\).*/\1/p' /root/setup.log | tail -1"; }
has_code() { [ -n "$(code)" ]; }
check "it shows a code" until_ok 600 has_code
check "root on m1 gives the keys" on 1 "kermanich member accept m2 $(code)"
check "setup ends well" until_ok 400 on 2 'grep -qx 0 /root/setup.end'
check "it is for tests as well, and nobody had to say so" on 2 'grep -qx "mode: test" /etc/kermanich/installation.yaml'
check "all places agree" until_ok 120 is test mode 1

check "m2 leaves the members" until_ok 200 on 2 'kermanich member leave --yes'
check "it goes on as a machine, still for tests" until_ok 120 on 2 'grep -q "\"mode\":\"test\"" /var/lib/kermanich-node/joined'
check "all places agree" until_ok 60 is test mode 1

say "== a patch"
# The files of the shop, for an installation. The program that counts comes later.
files() {
    sed "s/DIGEST/$HELLO/" "$HERE/shop/hello.yaml" | on "$1" 'mkdir -p /root/shop && cat > /root/shop/hello.yaml' &&
        sed -e "s/^installation: .*/installation: $3/" -e "s/^\(target: .*\).$/\1$2/" "$HERE/shop/target.yaml" | on "$1" 'cat > /root/shop/target.yaml'
}
# What the rest is about. If it is refused or does not come, nothing after it means anything.
need() { local f=$FAILED; check "$@"; [ $FAILED = "$f" ] || { on 1 'kermanich status' | tail -20; end; }; }
end() {
    say "failed steps: $FAILED"
    [ -n "${KEEP:-}" ] || for i in 1 2 3; do limactl delete -f "$(vm $i)" >/dev/null 2>&1; done
    [ $FAILED = 0 ]; exit
}
applied() { on "$1" 'kermanich apply /root/shop >/root/applied 2>&1 || { cat /root/applied; false; }'; }
files 1 a lab; files 3 b prod
need "the files are taken" applied 1
need "and in production" applied 3
need "the program runs" until_ok 300 is Hello answers
check "a plan changes nothing" prints 1 "copies" 'kermanich patch Service/hello copies=2 --plan'
check "nothing lies over it" prints 1 "no patches" kermanich patch list
check "two copies for an hour" on 1 'kermanich patch Service/hello copies=2 --for 1h >/dev/null'
check "they serve when the command returns" both_serve
check "another text over it" on 1 'kermanich patch Service/hello env.TEXT=Patched >/dev/null'
check "only that answers when the command returns" only Patched
check "the list has both, and what the files say" prints 1 "2 instead of 1" kermanich patch list
check "the files wait" refused 1 "patch" kermanich apply /root/shop
check "the core starts again" on 1 'systemctl restart kermanich-core'
check "and nothing is forgotten" until_ok 60 prints 1 "2 instead of 1" kermanich patch list
check "the first one goes" on 1 'kermanich patch drop 1 >/dev/null'
check "one copy again" is 1 copies
check "with the text of the second" only Patched
check "all go" on 1 'kermanich patch drop >/dev/null'
check "only what the files say answers when the command returns" only Hello
check "one for a short time" on 1 'kermanich patch Service/hello copies=3 --for 20s >/dev/null'
check "it is there" is 3 copies
check "it ends by itself" until_ok 60 is 1 copies
check "from changed files" on 1 'cp -r /root/shop /root/mine; sed -i "s/TEXT: Hello/TEXT: Mine/" /root/mine/hello.yaml; kermanich patch --from /root/mine >/dev/null'
check "only they answer" only Mine
check "and back" on 1 'kermanich patch drop >/dev/null'
check "the files of before fit exactly" until_ok 60 on 1 'kermanich plan /root/shop'

say "== a capture"
# m2 goes away at the end, and a disk on it would hold it back.
check "m2 gets nothing new" on 1 'kermanich node drain m2 --why "it goes away" --wait'
on 1 'cat > /root/shop/counter.yaml' < "$HERE/shop/counter.yaml"
need "a program that counts is taken" applied 1
runs() { on 1 'kermanich get Service/counter --json' | json 'any(c["name"] == "Ready" and c["answer"] == "Yes" for c in d["conditions"])' | grep -qx True; }
begins() { on 1 'kermanich logs Service/counter' | sed -n 's/.*begins with \([0-9]*\)$/\1/p' | tail -1; }
# The copy lies where the program and its disk are.
held() { for i in 1 2; do on $i 'lvs --noheadings -o lv_name'; done | grep -c 'cap-'; }
went_on() { [ "$(begins)" -gt 0 ]; }
need "it counts on a disk" until_ok 300 runs
sleep 5
check "a plan says what stops" prints 1 "These stop, in this order" kermanich env capture /shop --name seeded --plan
check "and makes nothing" is 0 held
check "production makes none" refused 3 "only in one for tests" kermanich env capture /shop --name seeded
need "a capture" on 1 'kermanich env capture /shop --name seeded >/root/capture.log 2>&1 || { cat /root/capture.log; false; }'
check "it is complete" prints 1 "seeded in /shop: complete" kermanich env captures
need "the disk is there twice" is 1 held
check "the program runs again" until_ok 120 runs
check "and goes on where it was" until_ok 30 went_on
check "the name is taken" refused 1 "already" kermanich env capture /shop --name seeded
on 1 "ssh-keygen -q -t ed25519 -N '' -f /root/approver; kermanich approver add root /root/approver.pub --software" >/dev/null
check "to let it go needs a signature" prints 1 "waits for a signature" kermanich env drop seeded --namespace /shop
sleep 10
need "without one it stays" is 1 held
sign() { local o; for o in $(on 1 'kermanich status' | grep -o 'kermanich approve op-[a-z0-9]*' | awk '{print $3}' | sort -u); do on 1 "kermanich approve $o --yes --key /root/approver" >/dev/null; done; is 0 held; }
check "with one it goes" until_ok 60 sign
check "the program did not notice" runs

say "== where it must not work"
check "production takes no patch" refused 3 "only in one for tests" kermanich patch Service/hello copies=2
check "nor one that is only planned" refused 3 "only in one for tests" kermanich patch Service/hello copies=2 --plan
# Somebody edits the word on the other machine.
W=/var/lib/kermanich-node/joined
on 2 "cp -a $W /root/; sed -i 's/\"mode\":\"test\"/\"mode\":\"\"/' $W; systemctl restart kermanich-node"
check "one machine that says something else is enough" until_ok 60 refused 1 "counts as production" kermanich patch Service/hello copies=2
check "and says which one" refused 1 "m2" kermanich patch Service/hello copies=2
on 2 "cp -a /root/joined $W; systemctl restart kermanich-node"
check "it is mended" until_ok 60 is test mode 1
# Another number than above: there the first tries may have worked, before m2 was heard again.
check "and patches go again" on 1 'kermanich patch Service/hello copies=3 >/dev/null'
# The word in the file of a production core.
on 3 'cp /etc/kermanich/installation.yaml /root/; echo "mode: test" >> /etc/kermanich/installation.yaml; systemctl restart kermanich-core kermanich-node'
until_ok 60 on 3 'kermanich status'
check "a word in a file makes no installation for tests" refused 3 "counts as production" kermanich patch Service/hello copies=2
on 3 'cp /root/installation.yaml /etc/kermanich/; systemctl restart kermanich-core kermanich-node'

say "== off a machine that was a member once"
check "m1 forgets it" until_ok 200 on 1 'kermanich node remove m2'
check "uninstall works there" on 2 'cp /usr/local/lib/kermanich/kermanich /root/kermanich; /root/kermanich uninstall --yes >/root/uninstall.log 2>&1 || { tail -20 /root/uninstall.log; false; }'
check "nothing of ours runs or lies there" on 2 '! ls -d /usr/local/lib/kermanich /var/lib/kermanich* /var/lib/openbao /etc/kermanich /etc/systemd/system/*kermanich* /run/kermanich* 2>/dev/null && ! pgrep -a kermanich && ! systemctl list-units --all --plain --no-legend "kermanich*" "openbao*" | grep .'
check "the installation goes on without it" until_ok 60 on 1 'kermanich node list --json | grep -q "\"m1\"" && ! kermanich node list --json | grep -q "\"m2\""'
check "and the program that counts still runs" until_ok 200 runs

end
