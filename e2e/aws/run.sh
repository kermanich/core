#!/bin/bash
# The programs for AWS as `kermanich setup` installs them (../../spec7-aws.md, section 7), on two members and with the
# simulated AWS, which runs on each of the two machines:
#   run.sh <folder with the Linux programs, aws.types and kermanich-aws-sim>
# OLD=<folder with a release without parts for AWS> tries the upgrade from it and back too.
# KEEP=1 leaves the VMs. They are clones of `kerm-base`; NAME is the beginning of their names.
set -uo pipefail
OUT=$(cd "${1:?folder with the programs}" && pwd) NAME=${NAME:-kerm-aws} FAILED=0 ALL="1 2" ACCOUNT=123456789012
# The simulated account needs the schemas of AWS (aws/schemas/fetch.sh), which do not belong to a release.
SCHEMAS=${SCHEMAS:-$(cd "$(dirname "$0")/../../.." && pwd)/aws/schemas/CloudformationSchema.zip}
[ -f "$SCHEMAS" ] || { echo "no schemas at $SCHEMAS: run aws/schemas/fetch.sh" >&2; exit 2; }
vm() { echo "$NAME-$1"; }
on() { local i=$1; shift; limactl shell --workdir / "$(vm "$i")" -- sudo bash -c "$*" 2> >(grep --line-buffered -v 'level=' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 2; done; }
no() { ! "$@"; }
json() { python3 -Ic "import json,sys; d=json.load(sys.stdin); print($1)"; }
is() { local want=$1; shift; [ "$("$@")" = "$want" ]; }
active() { on "$1" "systemctl is-active kermanich-broker-aws kermanich-engine-aws" | tr '\n' ' '; }
restarts() { on "$1" "systemctl show --value -p NRestarts kermanich-broker-aws kermanich-engine-aws" | tr -d '\n'; }
# state and text of a line of `kermanich doctor`
doctor() { on "$1" 'kermanich doctor --json' | json "next((f['state']+': '+f['text'] for f in d if f['what'].startswith('$2')), 'nothing')"; }
ready() { on 1 'kermanich get --json' | json "all(any(o['name']==n and o.get('ready') for o in (d if isinstance(d,list) else d['objects'])) for n in '$1'.split())"; }
accept() {
    local f end=$((SECONDS + 300))
    while [ $SECONDS -lt $end ]; do
        f=$(on 1 'kermanich node list --json' | json "next((n['fingerprint'] for n in d if n['name']=='$1' and n['state']=='joining'), '')" 2>/dev/null)
        [ -n "$f" ] && on 1 "kermanich node accept $1 '$f'" && return 0
        sleep 2
    done; return 1
}
# Runs a command among the processes of a unit, so that the kernel gives it the network of that unit.
as_unit() { on "$1" "echo \$\$ > /sys/fs/cgroup/kermanich.slice/$2.service/cgroup.procs && $3"; }

for i in $ALL; do
    limactl delete -f "$(vm $i)" >/dev/null 2>&1
    limactl --tty=false clone kerm-base "$(vm $i)" --memory 2 --cpus 2 --network lima:user-v2 >/dev/null || exit 1
done
${KERM_VM_START:-limactl --tty=false start} $(for i in $ALL; do vm $i; done) >/dev/null || exit 1
send() { tar -C "$2" -c $(cd "$2" && ls -d kermanich* aws.types 2>/dev/null) | limactl shell --workdir / "$(vm "$1")" -- sudo bash -c "mkdir -p $3 && tar -x --no-same-owner -C $3"; }
for i in $ALL; do
    on $i "set -e
hostnamectl set-hostname m$i; echo '127.0.1.1 m$i' >> /etc/hosts
d=/etc/systemd/network/10-netplan-eth0.network.d; mkdir -p \$d; printf '[Network]\nAddress=10.77.0.$i/24\n' > \$d/address.conf
networkctl reload; networkctl reconfigure eth0
mkdir -p /etc/kermanich; echo 'address: 10.77.0.$i' > /etc/kermanich/node.yaml
mkdir -p /root/targets/shop" || exit 1
    send $i "$OUT" /root/from || exit 1
    limactl shell --workdir / "$(vm $i)" -- sudo bash -c "cat > /root/schemas.zip" < "$SCHEMAS" || exit 1
    # As fast as the real one: a login for an hour that ends after three minutes would be no proof of anything.
    # A simulated account, and a simulated machine that tells its role to whoever may ask.
    on $i "set -e
install -m 755 /root/from/kermanich-aws-sim /usr/local/bin/
printf '[Service]\nEnvironment=KERMANICH_CFN_SCHEMAS=/root/schemas.zip\nExecStart=/usr/local/bin/kermanich-aws-sim --listen 127.0.0.1:7700 --roles --seed 7\nRestart=always\n' > /etc/systemd/system/test-aws.service
ip address add 169.254.169.254/32 dev lo
mkdir -p /srv/role; echo the-role > /srv/role/index.html
printf '[Service]\nExecStart=/usr/bin/python3 -I -m http.server -b 169.254.169.254 -d /srv/role 80\nRestart=always\n' > /etc/systemd/system/test-role.service
for u in broker engine; do d=/etc/systemd/system/kermanich-\$u-aws.service.d; mkdir -p \$d; printf '[Service]\nEnvironment=KERMANICH_AWS_SIMULATION=http://127.0.0.1:7700\n' > \$d/test.conf; done
systemctl daemon-reload; systemctl start test-aws test-role
for n in \$(seq 60); do curl -q -s -o /dev/null http://127.0.0.1:7700/ && exit 0; sleep 0.5; done
echo 'the simulated account does not answer' >&2; journalctl -u test-aws -n 5 --no-pager >&2; exit 1" || exit 1
done

setup() { local i=$1; shift; on $i "$* >/root/setup.log 2>&1 || { tail -5 /root/setup.log; false; }"; }
FIRST="--installation e2e --address 10.77.0.1"
if [ -n "${OLD:-}" ]; then
    say "== from a release without parts for AWS"
    OLD=$(cd "$OLD" && pwd); send 1 "$OLD" /root/old || exit 1
    check "setup of the old release" setup 1 "/root/old/kermanich setup --from /root/old $FIRST"
    up="/root/from/kermanich upgrade --yes"
    # This installation has no backup, and nothing in it is worth one.
    forward="$up --from /root/from --unsigned --without-backup 'a test'"
    on 1 "/root/from/kermanich upgrade pack /root/from" >/dev/null
    check "the plan of an upgrade" on 1 "$forward --plan >/dev/null"
    check "upgrade to a release with them" setup 1 "$forward"
    check "the programs came, and are off" is "inactive inactive " active 1
    check "back to the old release" setup 1 "$up back"
    check "they are gone again" on 1 "! ls /usr/local/lib/kermanich/*aws* /etc/systemd/system/kermanich-*-aws.service 2>/dev/null"
    check "the old release is well" on 1 "kermanich status >/dev/null"
    check "and forward again" setup 1 "$forward"
    check "the upgrade is finished" setup 1 "$up finish"
else
    check "setup of the first member" setup 1 "/root/from/kermanich setup --from /root/from --unsigned $FIRST"
fi

# A unit answers a call to the kernel that it forbids with "not permitted", and a program may go on without a word: the
# core could not hand its socket to the engines for weeks. Here such a call kills the program, so that somebody notices.
OURS_UNITS="kermanich-core kermanich-courier kermanich-engine-postgres kermanich-ui kermanich-broker-aws kermanich-engine-aws"
strict() {
    on "$1" "for u in $OURS_UNITS; do d=/etc/systemd/system/\$u.service.d; mkdir -p \$d; printf '[Service]\nSystemCallErrorNumber=kill\n' > \$d/strict.conf; done
systemctl daemon-reload; for u in $OURS_UNITS; do systemctl try-restart \$u; done"
    until_ok 60 on "$1" "kermanich status >/dev/null"
}
# A killed one says so in the journal: `status=31/SYS`.
obeys() { on "$1" "journalctl --no-pager -o cat _PID=1 | grep 'status=31/SYS'"; [ $? = 1 ]; }
check "it starts where a forbidden call is death" strict 1
check "the socket for the engines is theirs" on 1 "[ \$(stat -c %G /run/kermanich/budget.sock) = kermanich-engines ]"

say "== without an account"
check "both programs are off" is "inactive inactive " active 1
check "doctor finds nothing wrong with that" is "ok: no account is connected" doctor 1 AWS
check "the types of AWS are known" on 1 "kermanich explain AWS::SQS::Queue | grep -q VisibilityTimeout"
check "systemd finds no mistake in the units" on 1 "! systemd-analyze verify --man=no /etc/systemd/system/kermanich-*.service 2>&1 | grep -i 'kermanich.*\(unknown\|fail\|invalid\)'"

say "== connected, with a certificate that lives for an hour"
access="kermanich cloud connect aws --account $ACCOUNT --region eu-central-1"
# Every machine has a simulated account of its own, so the person applies the file in each.
apply() { on "$1" "python3 -Ic 'import json,sys; print(json.dumps({\"region\":\"eu-central-1\",\"name\":\"$STACK\",\"file\":json.load(sys.stdin)}))' | curl -q -fsS --data-binary @- http://127.0.0.1:7700/_sim/stack" | grep -qx '{}'; }
STACK=kermanich-e2e-access
check "the plan of it changes nothing" on 1 "cd /root && $access --plan >/dev/null && [ ! -e /etc/kermanich/accounts.yaml ]"
check "connect, reading only" on 1 "cd /root && $access --yes >/root/connect.log 2>&1 || { tail -5 /root/connect.log; false; }"
check "it says what the person has to do" on 1 "grep -q 'aws cloudformation deploy .*--template-file $STACK.json' /root/connect.log"
check "both run" is "active active " active 1
check "before the file is applied, AWS refuses" no on 1 "kermanich doctor aws --account $ACCOUNT --region eu-central-1"
on 1 "cat /root/$STACK.json" | apply 1 || exit 1
check "then the reader has every right" on 1 "kermanich doctor aws --account $ACCOUNT --region eu-central-1 | grep -q 'reader: has all rights'"
check "and nothing can be changed" on 1 "kermanich doctor aws --account $ACCOUNT --region eu-central-1 | grep -q 'writer: not allowed'"
FILES='kind: AWS::SQS::Queue\nname: orders\nspec: {VisibilityTimeout: 60}\n'
NET='kind: AWS::EC2::VPC\nname: net\nspec: {CidrBlock: 10.90.0.0/24}\n'
printf "$FILES" | on 1 "cat > /root/targets/shop/all.yaml"
printf "$NET" | on 1 "cat > /root/targets/shop/net.yaml"
check "the second step allows writing" on 1 "cd /root && $access --write --from /root/targets/shop --yes >/root/connect.log 2>&1 || { tail -5 /root/connect.log; false; }"
on 1 "cat /root/$STACK.json" | apply 1 || exit 1
check "the writer has every right" on 1 "kermanich doctor aws --account $ACCOUNT --region eu-central-1 | grep -q 'writer: has all rights'"
check "no key lies on the machine" on 1 "[ -z \"\$(ls -A /etc/kermanich/aws)\" ] && ! grep -q 'key:' /etc/kermanich/accounts.yaml"
check "the courier wrote down that the broker has a certificate" on 1 "grep -q BrokerCertificate /var/lib/kermanich-courier/audit.log"
check "setup again changes nothing about it" setup 1 "kermanich setup"
check "both run" is "active active " active 1
check "doctor asks AWS" is "ok: gives us the role that reads" doctor 1 "AWS account $ACCOUNT"
on 1 "kermanich id > /root/id; cat > /root/targets/shop/target.yaml <<X
target: \$(cat /root/id)
installation: e2e
namespace: /shop
aws: {account: \"$ACCOUNT\", region: eu-central-1, manage: true}
X
kermanich apply /root/targets/shop" || true
check "a queue and a network are made in the account" until_ok 180 is True ready "orders net"
on 1 "umask 077; echo secret > /etc/kermanich/aws/key; chown root:kermanich-broker /etc/kermanich/aws/key; chmod 640 /etc/kermanich/aws/key"
check "nobody else can read the key" no on 1 "for u in kermanich kermanich-aws kermanich-ui kermanich-postgres; do setpriv --reuid \$u --regid \$u --init-groups cat /etc/kermanich/aws/key 2>/dev/null && exit 0; done; exit 1"
check "nobody but the core borrows" on 1 "for u in kermanich-aws kermanich-ui kermanich-postgres nobody; do g=\$(id -g \$u); setpriv --reuid \$u --regid \$g --init-groups /usr/local/lib/kermanich/kermanich doctor 2>/dev/null | grep -q 'gives us the role' && exit 1; done; exit 0"
check "the engine cannot reach the core's door for people" no on 1 "setpriv --reuid kermanich-aws --regid kermanich-aws --init-groups kermanich status >/dev/null 2>&1"
check "the engine asks before each call" on 1 "kermanich status aws | grep -q ' a second allowed, [1-9]'"
role="curl -q -sS --max-time 3 http://169.254.169.254/ | grep -q the-role"
check "the broker reaches the role of the machine" as_unit 1 kermanich-broker-aws "$role"
for u in kermanich-core kermanich-engine-aws kermanich-engine-postgres kermanich-ui openbao; do check "$u does not" no as_unit 1 $u "$role 2>/dev/null"; done

say "== they are killed"
before=$(restarts 1)
on 1 "systemctl kill -s KILL kermanich-broker-aws kermanich-engine-aws"
check "systemd starts them again" until_ok 30 is "active active " active 1
check "and only once" is 11 restarts 1
[ "$before" = 00 ] || say "      restarts before: $before"
on 1 "sed -i 's/60/90/' /root/targets/shop/all.yaml; kermanich apply /root/targets/shop" || true
check "a change arrives after that" until_ok 120 on 1 "kermanich get AWS::SQS::Queue/orders -n /shop --json | grep -q '\"VisibilityTimeout\": *90'"

say "== what it costs, and what is left"
place="--account $ACCOUNT --region eu-central-1"
check "the price of a folder names what costs by use" on 1 "kermanich cloud price /root/targets/shop | grep 'orders' | grep -q 'by use'"
on 1 "ssh-keygen -q -t ed25519 -N '' -f /root/approver; kermanich approver add root /root/approver.pub --software" >/dev/null
sign() { on 1 'for o in $(kermanich status | grep -o "kermanich approve op-[a-z0-9]*" | cut -d" " -f3 | sort -u); do kermanich approve $o --yes --key /root/approver; done' >/dev/null 2>&1; }
left() { on 1 "kermanich cloud left aws $place --json" | json "' '.join(sorted(str(x['object']).split('/')[-1] for x in d['left']))"; }
check "everything with our mark is found" until_ok 60 is "net orders" left
check "and a script sees that something is there" on 1 "kermanich cloud left aws $place >/dev/null; [ \$? = 2 ]"
on 1 "rm /root/targets/shop/net.yaml; kermanich apply /root/targets/shop" || true
sleep 20
check "a network that no file names waits for a signature, as half of a target" is "net orders" left
signed_left() { sign; left; }
check "and is gone after it" until_ok 180 is "orders" signed_left

say "== from Terraform, and back"
sim() { on 1 "curl -q -fsS --data-binary @- http://127.0.0.1:7700/_sim/$1"; }
made() { printf '{"region":"eu-central-1","kind":"%s","model":%s}' "$1" "$2" | sim make | json 'd["id"]'; }
net=$(made AWS::EC2::VPC '{"CidrBlock":"10.91.0.0/24"}') queue=$(made AWS::SQS::Queue '{"QueueName":"old-orders"}')
made AWS::SQS::Queue '{"QueueName":"of-somebody-else"}' >/dev/null
# What `terraform show -json` says. Terraform itself does not run here: e2e/aws/real does that.
r() { printf '{"address":"%s.old","mode":"managed","type":"%s","values":{"id":"%s"}}' "$1" "$1" "$2"; }
printf '{"format_version":"1.0","values":{"root_module":{"resources":[%s,%s]}}}' "$(r aws_vpc "$net")" "$(r aws_sqs_queue "$queue")" | on 1 "cat > /root/state.json"
check "import takes what is in the state" on 1 "cd /root && kermanich import aws $place --to targets/old --terraform state.json >/root/import.log 2>&1 || { cat /root/import.log; false; }"
check "and nothing else" on 1 "grep -rq old-orders /root/targets/old && ! grep -rq of-somebody-else /root/targets/old"
check "the way out of Terraform and the way back are written" on 1 "cd /root && sh -n old-leave-terraform.sh && grep -q 'state rm' old-leave-terraform.sh && [ \$(grep -c '^import {' old-back-to-terraform.tf) = 2 ]"
# Everything in the account, without tags.
account() { on 1 "curl -q -fsS http://127.0.0.1:7700/_sim/objects" | json "json.dumps(sorted((o['kind'], o['id'], {k: v for k, v in o['model'].items() if k != 'Tags'}) for o in d if o['id'] in ('$net', '$queue')), sort_keys=True)"; }
tags() { on 1 "curl -q -fsS http://127.0.0.1:7700/_sim/objects" | json "sum('kermanich:installation' in json.dumps(o['model'].get('Tags')) for o in d if o['id'] in ('$net', '$queue'))"; }
before=$(account)
check "both are in the account before" is "2" json "len(d)" <<<"$before"
# What says that nothing has changed proves something only if the step before it was done.
known() { on 1 "kermanich get --json" | json "sum('$net' in json.dumps(o) or 'old-orders' in json.dumps(o) for o in (d if isinstance(d, list) else d['objects']))"; }
untouched() { [ -n "$OURS" ] && [ "$(account)" = "$before" ]; }
OURS=
check "only looking" on 1 "kermanich apply /root/targets/old"
check "kermanich knows both" until_ok 120 is 2 known
check "and has changed nothing" is "0" tags
check "it is ours after one word in target.yaml" on 1 "sed -i 's/manage: false/manage: true/' /root/targets/old/target.yaml; grep -q 'manage: true' /root/targets/old/target.yaml && kermanich apply /root/targets/old"
check "then both have our mark" until_ok 300 is "2" tags
[ "$(tags)" = 2 ] && OURS=1
check "and nothing else changed" untouched
check "back: only looking again" on 1 "sed -i 's/manage: true/manage: false/' /root/targets/old/target.yaml; kermanich apply /root/targets/old"
check "forgetting both waits for a signature" on 1 "echo 'retire: true' >> /root/targets/old/target.yaml; kermanich apply /root/targets/old; [ \$? = 3 ]"
forgotten() { sign; [ -n "$OURS" ] && [ "$(known)" = 0 ]; }
check "after a signature kermanich knows neither of them" until_ok 180 forgotten
check "both are still there, as they were" untouched

say "== a second member"
token=$(on 1 "kermanich member add m2 --json" | json 'd["token"]')
kit=$(on 1 'kermanich member kit /root/kit >/dev/null && base64 -w0 /root/kit && rm /root/kit')
accept m2 & a=$!
check "it joins" on 2 "umask 077; echo $kit | base64 -d > /root/kit; /root/from/kermanich setup --from /root/from --unsigned --address 10.77.0.2 --kit /root/kit --member $token >/root/setup.log 2>&1; r=\$?; rm -f /root/kit; [ \$r = 0 ] || tail -5 /root/setup.log; exit \$r"
wait $a
on 1 "cat /root/$STACK.json" | apply 2
check "it has the account" is "active active " active 2
check "and AWS gives it the role" is "ok: gives us the role that reads" doctor 2 "AWS account $ACCOUNT"

check "the second one starts where a forbidden call is death" strict 2

say "== one command for both members"
key=$(on 1 "[ -e /root/.ssh/id_ed25519 ] || ssh-keygen -q -t ed25519 -N '' -f /root/.ssh/id_ed25519; cat /root/.ssh/id_ed25519.pub")
on 2 "mkdir -p /root/.ssh; echo '$key' >> /root/.ssh/authorized_keys; chmod 600 /root/.ssh/authorized_keys; cp /etc/kermanich/accounts.yaml /root/before; rm /etc/kermanich/accounts.yaml"
ssh="--ssh 'ssh -o StrictHostKeyChecking=accept-new'"
check "connect again tells both" on 1 "cd /root && $access --write --from /root/targets/shop $ssh --yes >/root/connect.log 2>&1 || { tail -5 /root/connect.log; false; }"
check "the other member has the same" on 2 "cmp /etc/kermanich/accounts.yaml /root/before"
check "and its programs run" is "active active " active 2

say "== a machine in AWS uses its own role"
on 1 "systemctl stop test-aws; sed -i 's/--roles/--roles --machine-role kermanich-e2e-member/' /etc/systemd/system/test-aws.service; systemctl daemon-reload; systemctl start test-aws"
check "the simulated account is there again, empty" until_ok 60 on 1 "curl -q -fsS -o /dev/null http://127.0.0.1:7700/_sim/now"
# The shell needs the way to the simulation too: the command asks the broker on each member for the role.
check "connect with the role of the machine" on 1 "cd /root && KERMANICH_AWS_SIMULATION=http://127.0.0.1:7700 $access --write --proof machine --without m2 --yes >/root/connect.log 2>&1 || { tail -5 /root/connect.log; false; }"
on 1 "cat /root/$STACK.json" | apply 1
# This file was written without `--from`. The queue is still there, so its type has to be in it all the same.
check "the reader has every right, also for what is there already" on 1 "r=\$(kermanich doctor aws --account $ACCOUNT --region eu-central-1); grep -q 'reader: has all rights' <<<\"\$r\" || { echo \"\$r\"; false; }"
check "and the writer" on 1 "kermanich doctor aws --account $ACCOUNT --region eu-central-1 | grep -q 'writer: has all rights'"

check "no program of the first member made a call that its unit forbids" obeys 1
check "none of the second either" obeys 2

say "== the account is taken away"
check "disconnect, on both members" on 1 "kermanich cloud disconnect aws --account $ACCOUNT --region eu-central-1 $ssh --yes >/root/connect.log 2>&1 || { tail -5 /root/connect.log; false; }"
check "it says how the rights end" on 1 "grep -q 'delete-stack .*--stack-name $STACK' /root/connect.log"
check "the other member forgot it too" on 2 "[ ! -e /etc/kermanich/accounts.yaml ]"
check "setup leaves them off" setup 1 "kermanich setup"
check "both are off" is "inactive inactive " active 1
check "after a restart of the machine too" bash -c "limactl stop $(vm 1) >/dev/null 2>&1; limactl --tty=false start $(vm 1) >/dev/null 2>&1"
check "kermanich is back" until_ok 180 on 1 "kermanich status >/dev/null"
check "both are still off" is "inactive inactive " active 1

say "failed steps: $FAILED"
[ $FAILED = 0 ] || on 1 "journalctl -u 'kermanich-*-aws' -n 30 --no-pager; kermanich doctor" || true
[ -n "${KEEP:-}" ] || for i in $ALL; do limactl delete -f "$(vm $i)" >/dev/null 2>&1; done
exit $FAILED
