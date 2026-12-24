#!/bin/bash
# What only a real account can prove (../../../spec7-aws.md, section 9), the cheapest first. IT COSTS MONEY.
#   ACCOUNT=<its 12 digits> ./run.sh <folder with the Linux programs for arm64 and aws.types> [stages]
# Stages: files machine objects terraform group volume wayin database. Without any: files. README.md says what each one costs.
# `machine` comes by itself before the later ones, and `group` before `volume`. At the end everything goes, also after a mistake or Ctrl-C.
#
# Needs here: `aws` with a login that has administrator rights in ACCOUNT, `ssh`, `python3`, `curl`.
#   KERMANICH=<program>  `kermanich` for this machine, if it is not in the PATH
#   REGION=eu-central-1  UNTIL=02:00 (an hour before that it stops, whatever it is doing, and everything goes)
#   EMPTY=<folder with kermanich-aws-empty for this computer, and aws.types>  for all stages but `files`
#   TOFU=<tofu or terraform>  for the stage `terraform`
#   ZONE=<zone in Route 53> NAME=<a name in it>  for a public name in the stage `wayin`. Without them only the balancer
#   KEEP=1  leaves everything until then, and prints how to remove it before
#   LIMIT=<seconds>  stops it earlier. Only for test.sh
#   OUTSIDE=<ssh target of a member that is not in AWS>  only connects that one, with a certificate, and takes it back
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) REGION=${REGION:-eu-central-1} UNTIL=${UNTIL:-02:00} K=${KERMANICH:-kermanich}
ACCOUNT=${ACCOUNT:?the account that this may use, 12 digits} OUT=$(cd "${1:?folder with the programs}" && pwd) && shift || exit 1
STAGES=" ${*:-files} " RUN=trial-$(date +%s) FAILED=0 MEMBER= BUILDER= WORK=$(mktemp -d) AT=
export AWS_PAGER= AWS_DEFAULT_REGION=$REGION
START=kermanich-$RUN-start ACCESS=kermanich-$RUN-access

exec 3>&1 4>&2
# The number of the account is in no log.
say() { printf '%s  %s\n' "$(date +%T)" "$*" | sed "s/$ACCOUNT/<account>/g"; }
check() { local what=$1; shift; if "$@" >"$WORK/last" 2>&1; then say "PASS  $what"; else say "FAIL  $what"; tail -8 "$WORK/last" | sed "s/$ACCOUNT/<account>/g; s/^/      /"; FAILED=$((FAILED + 1)); return 1; fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@"; do [ $SECONDS -lt $end ] || return 1; sleep 5; done; }
no() { ! "$@"; }
# says <words> <command>: only what it says counts. AWS ends a dry run that would have worked with an error code too.
says() { local x; x=$("${@:2}" 2>&1); printf '%s\n' "$x"; grep -qi -- "$1" <<<"$x"; }
json() { python3 -Ic "import json,sys; d=json.load(sys.stdin); print($1)"; }
has() { case "$STAGES" in *" $1 "*) ;; *) return 1 ;; esac; }
left_minutes() { python3 -Ic 'import datetime,sys; n=datetime.datetime.now(); h,m=map(int,sys.argv[1].split(":")); e=n.replace(hour=h,minute=m,second=0); e+=datetime.timedelta(days=e<=n); print(int((e-n).total_seconds()//60))' "$UNTIL"; }
SSH=(-o StrictHostKeyChecking=accept-new -o UserKnownHostsFile="$WORK/known" -o ConnectTimeout=10 -o ServerAliveInterval=15 -i "$WORK/key" -o IdentitiesOnly=yes)
# on <command>: as root on the member
on() { if [ -n "${OUTSIDE:-}" ]; then ssh -o ConnectTimeout=10 "$OUTSIDE" "sudo bash -c $(printf %q "$*")"; else ssh "${SSH[@]}" "admin@$MEMBER" "sudo bash -c $(printf %q "$*")"; fi; }
# The command `aws cloudformation deploy …` that kermanich printed, run by the person. $1: file with the output
person() { local c; c=$(grep -o 'aws cloudformation deploy .*' "$1" | head -1); [ -n "$c" ] || { echo "it printed no command"; return 1; }; (cd "$WORK" && eval "$c ${2:-}"); }
output() { aws cloudformation describe-stacks --stack-name "$START" --query "Stacks[0].Outputs[?OutputKey=='$1'].OutputValue" --output text; }
machines() { aws ec2 describe-instances --filters "Name=tag:kermanich:$1,Values=$RUN" 'Name=instance-state-name,Values=pending,running,stopping,stopped' --query 'Reservations[].Instances[].InstanceId' --output text; }
# The disks of the namespace /volume. Those that machines start from have the mark of another target.
ebs() { local t; t=$(on 'cat /root/volume.id') && [ -n "$t" ] || return 1; aws ec2 describe-volumes --filters "Name=tag:kermanich:target,Values=$t" --query 'Volumes[].VolumeId' --output text; }
power() { if [ "$1" = off ]; then aws ec2 stop-instances --instance-ids "$2" && aws ec2 wait instance-stopped --instance-ids "$2"; else aws ec2 start-instances --instance-ids "$2" && aws ec2 wait instance-running --instance-ids "$2"; fi; }
images() { aws ec2 describe-images --owners self --filters "Name=tag:kermanich:start,Values=$RUN" --query 'Images[].[ImageId, BlockDeviceMappings[0].Ebs.SnapshotId]' --output text; }
# Only AWS's own word that there is none counts. Any other error means that it may be there.
no_stack() { local e; e=$(aws cloudformation describe-stacks --stack-name "$1" 2>&1 >/dev/null) && return 1; grep -q 'does not exist' <<<"$e"; }
# none <command>: it answered, and with nothing. An error is no answer.
none() { local x; x=$("$@") || return 1; [ -z "$x" ] || [ "$x" = None ] || { echo "$x"; return 1; }; }

[ "$(aws sts get-caller-identity --query Account --output text)" = "$ACCOUNT" ] || { echo "the login is not for the account ACCOUNT"; exit 1; }
has volume && ! has group && STAGES="$STAGES group "
for s in objects terraform group wayin database; do has $s && ! has machine && STAGES="$STAGES machine "; done
need=20; for s in "machine 40" "objects 40" "terraform 30" "group 40" "volume 60" "wayin 40" "database 60"; do has "${s% *}" && need=$((need + ${s#* })); done
# The last hour is for watch.sh, if the run cannot take away its things itself.
room=$(($(left_minutes) - 60))
[ $room -ge $need ] || { echo "that can take $need minutes, and until an hour before $UNTIL there are only $room"; exit 1; }
EMPTY=${EMPTY:+$(cd "$EMPTY" && pwd)}
[ "$STAGES" = " files " ] || [ -n "${OUTSIDE:-}" ] || [ -x "$EMPTY/kermanich-aws-empty" ] || { echo "EMPTY: the folder with kermanich-aws-empty for this computer. Without it nobody could clean up after a run that hangs"; exit 1; }
say "$RUN, stages:$STAGES"

. "$HERE/volume.sh"

# ---- the end, always ----
target() { on "kermanich id > /root/$1.id; mkdir -p /root/targets/$1; printf 'target: %s\ninstallation: $RUN\nnamespace: /$1\naws: {account: \"$ACCOUNT\", region: $REGION, manage: ${2:-true}}\n' \$(cat /root/$1.id) > /root/targets/$1/target.yaml"; }
apply() { on "kermanich apply /root/targets/$1"; }
approve() { on 'for o in $(kermanich status | grep -o "kermanich approve op-[a-z0-9]*" | cut -d" " -f3 | sort -u); do kermanich approve $o --yes --key /root/approver; done'; }
# Is everything of a namespace ready, and is there anything at all?
ready() { on "kermanich get -n $1 --json" | json "'yes' if (l := (d if isinstance(d, list) else d['objects'])) and all(o.get('ready') for o in l) else 'no'" | grep -qx yes; }
changed() { aws logs describe-log-groups --log-group-name-prefix "/$RUN/" --query 'logGroups[].retentionInDays' --output text | grep -qx 14; }
nothing_left() { approve >/dev/null 2>&1; on "kermanich cloud left aws --account $ACCOUNT --region $REGION" | tee "$WORK/left"; return "${PIPESTATUS[0]}"; }
finish() {
    trap - EXIT INT TERM
    exec >&3 2>&4 # Ctrl-C in the middle of a step comes while its output goes to a file.
    if [ -n "${KEEP:-}" ]; then
        touch "$GONE.keep"
        say "left standing until $(at_time $LAST). IT COSTS MONEY. Stacks: $ACCESS, $START. Work folder: $WORK"
        [ -n "$MEMBER" ] && say "the member: ssh -i $WORK/key admin@$MEMBER"
        exit $FAILED
    fi
    say "== the end"
    local before=$FAILED
    if [ -n "$AT" ]; then
        on 'for t in /root/targets/*/target.yaml; do grep -q "^retire" $t || echo "retire: true" >> $t; find $(dirname $t) -type f ! -name target.yaml -delete; kermanich apply $(dirname $t); done' >/dev/null 2>&1
        check "everything that kermanich made is gone" until_ok 2400 nothing_left
        check "AWS says which last snapshots there are" aws rds describe-db-snapshots --snapshot-type manual --max-items 1
        snapshots=$(aws rds describe-db-snapshots --snapshot-type manual --query "DBSnapshots[?contains(DBSnapshotIdentifier, '$RUN')].DBSnapshotIdentifier" --output text)
        for s in $snapshots; do say "      the last snapshot $s was there, as it should be. Deleted now"; aws rds delete-db-snapshot --db-snapshot-identifier "$s" >/dev/null; done
        check "disconnect" on "kermanich cloud disconnect aws --account $ACCOUNT --region $REGION --yes"
    fi
    # The image of the stage `group`, and the machine that it was made on, if that one is still there.
    [ -z "$BUILDER" ] || aws ec2 terminate-instances --instance-ids "$BUILDER" >/dev/null
    images | while read -r i snap; do aws ec2 deregister-image --image-id "$i" >/dev/null; aws ec2 delete-snapshot --snapshot-id "$snap"; done
    if ! no_stack "$ACCESS"; then
        aws cloudformation delete-stack --stack-name "$ACCESS"
        check "the rights are gone" aws cloudformation wait stack-delete-complete --stack-name "$ACCESS"
    fi
    if ! no_stack "$START"; then
        aws cloudformation delete-stack --stack-name "$START"
        check "the machine and its network are gone" aws cloudformation wait stack-delete-complete --stack-name "$START"
    fi
    # AWS's list of tagged things is late by some minutes, and names things that are gone. So the machines are asked for directly.
    for t in kermanich:installation kermanich:start; do
        aws resourcegroupstaggingapi get-resources --tag-filters "Key=$t,Values=$RUN" --query 'ResourceTagMappingList[].ResourceARN' --output text | tr '\t' '\n' | grep . | while read -r x; do say "      AWS still lists $x"; done
    done
    no_machine() { none machines start && none machines installation; }
    disks() { aws ec2 describe-volumes --filters "Name=tag:kermanich:start,Values=$RUN" --query 'Volumes[].VolumeId' --output text; }
    asks() { aws ec2 describe-spot-instance-requests --filters 'Name=state,Values=open,active,disabled' "Name=launch.key-name,Values=kermanich-$RUN" --query 'SpotInstanceRequests[].SpotInstanceRequestId' --output text; }
    check "no machine is left" until_ok 300 no_machine
    check "no disk is left" until_ok 120 none disks
    check "no image is left" until_ok 60 none images
    # A persistent request would start another machine.
    r=$(asks) || { say "FAIL  AWS did not say whether a request for spot machines is left"; FAILED=$((FAILED + 1)); }
    [ -z "$r" ] || { say "FAIL  a request for spot machines was left: cancelled now"; FAILED=$((FAILED + 1)); aws ec2 cancel-spot-instance-requests --spot-instance-request-ids $r >/dev/null; }
    # Whatever went wrong here, clean.sh looks at it once more.
    if [ $FAILED = "$before" ]; then touch "$GONE"; elif [ -z "${OUTSIDE:-}" ]; then say "clean.sh begins now, and goes on without this window: $NOTES"; fi
    say "failed steps: $FAILED"
    # Not beside this script: they name addresses and the account.
    for l in "$WORK"/*.log; do [ ! -e "$l" ] || cp "$l" "$LOGS/$RUN-$(basename "$l")"; done; rm -r "$WORK"
    exit $FAILED
}
at_time() { python3 -Ic 'import sys,time; print(time.strftime("%H:%M", time.localtime(int(sys.argv[1]))))' "$1"; }
LAST=$(($(date +%s) + ${LIMIT:-$((need * 60))})) LOGS=${LOGS:-$HOME/kermanich-trials}
[ -z "${KEEP:-}" ] || [ -n "${LIMIT:-}" ] || LAST=$(($(date +%s) + room * 60))
mkdir -p "$LOGS"; GONE=$LOGS/$RUN.gone NOTES=$LOGS/$RUN.log
if [ -z "${OUTSIDE:-}" ]; then
    # In a session of its own, so that neither Ctrl-C nor a closed window reaches it.
    ACCOUNT=$ACCOUNT REGION=$REGION python3 -Ic 'import os,sys; os.fork() and os._exit(0); os.setsid(); os.execvp(sys.argv[1], sys.argv[1:])' \
        "$HERE/watch.sh" $$ $LAST "$GONE" "$HERE/clean.sh" "$RUN" ${EMPTY:+"$EMPTY"} </dev/null >"$NOTES" 2>&1
    say "at $(at_time $LAST) at the latest this is stopped and everything of it goes, also if it hangs or this window is closed. What happens then: $NOTES"
    say "the computer has to stay awake and logged in to AWS until then. By hand: ACCOUNT=<account> REGION=$REGION $HERE/clean.sh $RUN $EMPTY"
    command -v caffeinate >/dev/null && { caffeinate -i -s -w $$ & }
fi
trap finish EXIT
trap 'exit 130' INT TERM

# ---- stages ----
connect() { # <name of the log> <more options>
    local log=$WORK/$1.log; shift
    on "cd /root && kermanich cloud connect aws --account $ACCOUNT --region $REGION --yes $*" > "$log" 2>&1 || { cat "$log"; return 1; }
    on "cat /root/$ACCESS.json" > "$WORK/$ACCESS.json" && person "$log"
}
rights() { says "$1: $2" on "kermanich doctor aws --account $ACCOUNT --region $REGION"; }

if [ -n "${OUTSIDE:-}" ]; then
    # Roles Anywhere costs nothing.
    RUN=$(on 'kermanich doctor --json >/dev/null; sed -n "s/^installation: *//p" /etc/kermanich/*.yaml | head -1') ACCESS=kermanich-$RUN-access AT=yes
    check "connect from outside AWS" connect outside --proof certificate
    check "the reader has every right, with a certificate for an hour" until_ok 180 rights reader "has all rights"
    exit
fi

ssh-keygen -q -t ed25519 -N '' -f "$WORK/key"
me=$(curl -q -fsS https://checkip.amazonaws.com)
"$K" cloud start aws --installation "$RUN" --region "$REGION" --members 1 --trial --ssh-key "$WORK/key.pub" --ssh-from "$me/32" --file "$WORK/start.yaml" > "$WORK/start.log" || exit 1

if has files; then
    say "== files: nothing is made, no cost"
    check "AWS takes the file for the first machines" aws cloudformation validate-template --template-body "file://$WORK/start.yaml"
    check "and would make everything in it" person "$WORK/start.log" --no-execute-changeset
    aws cloudformation delete-stack --stack-name "$START"; aws cloudformation wait stack-delete-complete --stack-name "$START"
    check "the image of Debian 13 is found" says DryRunOperation aws ec2 run-instances --dry-run --instance-market-options MarketType=spot \
        --instance-type t4g.medium --image-id "resolve:ssm:/aws/service/debian/release/13/latest/arm64"
fi

if has machine; then
    say "== machine: one spot machine, about 0.03 dollars an hour"
    check "the person makes the network and the machine" person "$WORK/start.log" || exit 1
    read -r INSIDE MEMBER <<<"$(output Member1)"; NET=$(output Network) SUBNETS=$(output Subnets) GROUP=$(output SecurityGroup)
    check "SSH answers" until_ok 300 on true || exit 1
    tar -C "$OUT" -c $(cd "$OUT" && ls -d kermanich* bao* aws.types 2>/dev/null) | ssh "${SSH[@]}" "admin@$MEMBER" "sudo mkdir -p /root/from && sudo tar -x --no-same-owner -C /root/from"
    disk=$(on "lsblk -bdnro NAME,SIZE,TYPE | awk '\$3==\"disk\"' | sort -nk2 | head -1 | cut -d' ' -f1")
    check "setup of the first member" on "/root/from/kermanich setup --from /root/from --unsigned --installation $RUN --address $INSIDE --store-disk /dev/$disk" || exit 1
    AT=yes
    on "ssh-keygen -q -t ed25519 -N '' -f /root/approver; kermanich approver add root /root/approver.pub --software" >/dev/null
    check "connect, reading only" connect connect || exit 1
    check "it found out by itself that the machine has a role in AWS" no grep -q 'associate-iam-instance-profile' "$WORK/connect.log"
    check "the reader has every right" until_ok 180 rights reader "has all rights"
    check "nothing can be changed yet" rights writer "not allowed"
fi

if has objects; then
    say "== objects: one of each type that a start needs, less than 0.05 dollars"
    target objects
    sed "s/@RUN@/$RUN/g; s/@REGION@/$REGION/g" "$HERE/objects.yaml" | on "cat > /root/targets/objects/all.yaml"
    check "the second step allows writing" connect write --write --from /root/targets/objects
    check "the writer has every right" until_ok 180 rights writer "has all rights"
    check "the price is known before" on "kermanich cloud price /root/targets/objects | tee /dev/stderr | grep -q 'dollars'"
    check "they are planned" on "kermanich plan /root/targets/objects; [ \$? = 2 ]"
    check "they are applied" apply objects
    check "and all are ready" until_ok 1200 ready /objects
    check "the same files again change nothing" on "kermanich plan /root/targets/objects"
    on "sed -i 's/VisibilityTimeout: 60/VisibilityTimeout: 90/; s/RetentionInDays: 7/RetentionInDays: 14/' /root/targets/objects/all.yaml"
    check "a change arrives" eval 'apply objects && until_ok 600 changed'
    say "-- what the writer must not do"
    # AWS says for a dry run whether it would have been allowed. The keys stay on the member, and end with it.
    on "cat > /root/thief.py" < "$HERE/thief.py"
    id=$(aws ec2 describe-instances --filters "Name=tag:kermanich:start,Values=$RUN" 'Name=instance-state-name,Values=running' --query 'Reservations[0].Instances[0].InstanceId' --output text)
    check "a stolen writer cannot end the member, mark it, or raise its rights" on "python3 -I /root/thief.py $REGION arn:aws:iam::$ACCOUNT:role/kermanich-$RUN $id"
    check "what the account has cost can be read" on "kermanich cloud costs --days 3" || say "      the owner of the account may still have to allow roles to see bills"
fi

if has terraform; then
    say "== terraform: things that cost nothing, made by it and taken over"
    TF=$WORK/tf; mkdir -p "$TF"; sed "s/@RUN@/$RUN/g; s/@REGION@/$REGION/g" "$HERE/shop.tf" > "$TF/main.tf"
    tf() { (cd "$TF" && "${TOFU:?tofu or terraform}" "$@"); }
    # The state holds everything that the way back needs, so the resources go with Terraform again at the end.
    check "Terraform makes them" eval 'tf init -input=false && tf apply -input=false -auto-approve'
    tf show -json | on "umask 077; cat > /root/state.json"
    check "import of what is in the state" on "cd /root && kermanich import aws --account $ACCOUNT --region $REGION --to targets/shop --terraform state.json; r=\$?; rm state.json; exit \$r"
    check "all of it goes, and nothing stays" on "grep -c \"^  '\" /root/shop-leave-terraform.sh | grep -qx 8"
    check "the plan changes nothing" eval "on 'kermanich plan /root/targets/shop --json' | json \"'yes' if all(l['action'] == 'none' or l['object'].startswith('Namespace') for l in d['lines']) else 'no'\" | grep -qx yes"
    check "it is applied, only looking" apply shop
    cp "$TF/main.tf" "$WORK/blocks"; for f in shop-leave-terraform.sh shop-back-to-terraform.tf; do on "cat /root/$f" > "$WORK/$f"; done
    sed -n '/^terraform/,/^# ----/p' "$WORK/blocks" > "$TF/main.tf"
    check "it leaves Terraform, whose plan is empty" says "No changes" eval "cd '$TF' && TERRAFORM='$TOFU' sh '$WORK/shop-leave-terraform.sh'"
    check "kermanich may write" connect take --write --from /root/targets/shop
    on "sed -i 's/manage: false/manage: true/' /root/targets/shop/target.yaml"
    check "it changes hands" apply shop
    sleep 300
    check "nothing differs after that" on "kermanich plan /root/targets/shop"
    on "sed -i 's/manage: true/manage: false/' /root/targets/shop/target.yaml"; apply shop >/dev/null
    cp "$WORK/blocks" "$TF/main.tf"; cp "$WORK/shop-back-to-terraform.tf" "$TF/back.tf"
    check "and back: Terraform imports 8 and changes nothing" says "8 to import, 0 to add, 0 to change, 0 to destroy" tf plan -input=false
    check "Terraform has them again" tf apply -input=false -auto-approve
    on "echo 'retire: true' >> /root/targets/shop/target.yaml; find /root/targets/shop -type f ! -name target.yaml -delete; kermanich apply /root/targets/shop" >/dev/null
    check "Terraform removes them" tf destroy -input=false -auto-approve || say "      LOOK: what Terraform made is still there. Its state: $TF"
fi

if has group; then
    say "== group: an image with our programs, and machines that join by themselves. About 0.02 dollars an hour each"
    read -r a _ <<<"$SUBNETS"
    BUILDER=$(aws ec2 run-instances --image-id "resolve:ssm:/aws/service/debian/release/13/latest/arm64" --instance-type t4g.small --key-name "kermanich-$RUN" \
        --subnet-id "$a" --security-group-ids "$GROUP" --associate-public-ip-address --instance-market-options MarketType=spot \
        --metadata-options HttpTokens=required --tag-specifications "ResourceType=instance,Tags=[{Key=kermanich:start,Value=$RUN}]" "ResourceType=volume,Tags=[{Key=kermanich:start,Value=$RUN}]" \
        --query 'Instances[0].InstanceId' --output text)
    check "a machine for the image" aws ec2 wait instance-running --instance-ids "$BUILDER"
    at=$(aws ec2 describe-instances --instance-ids "$BUILDER" --query 'Reservations[0].Instances[0].PublicIpAddress' --output text)
    there() { ssh "${SSH[@]}" "admin@$at" "$@"; }
    check "it answers" until_ok 300 there true
    # As docs/aws/image.md says it.
    put() { tar -C "$OUT" -c $(cd "$OUT" && ls -d kermanich* gobgp* restic* images.tar proxy.tar manifest.json 2>/dev/null) | there "mkdir kermanich && tar -x -C kermanich && sudo kermanich/kermanich setup --image --from kermanich --unsigned && rm -r kermanich && sudo cloud-init clean --logs --machine-id && sync"; }
    check "our programs are on it" put
    IMAGE=$(aws ec2 create-image --instance-id "$BUILDER" --name "kermanich-$RUN" \
        --tag-specifications "ResourceType=image,Tags=[{Key=kermanich:start,Value=$RUN}]" "ResourceType=snapshot,Tags=[{Key=kermanich:start,Value=$RUN}]" --query ImageId --output text)
    check "the image is made" until_ok 1200 aws ec2 wait image-available --image-ids "$IMAGE"
    aws ec2 terminate-instances --instance-ids "$BUILDER" >/dev/null; BUILDER=
    target group
    size() { printf 'kind: NodeGroup\nname: %s\nspec:\n  class: aws\n  machines: %s\n  aws: {type: t4g.small, image: %s, subnet: %s, securityGroups: [%s], role: %s-machines}\n' "$RUN" "$1" "$IMAGE" "$a" "$GROUP" "$RUN" | on "cat > /root/targets/group/all.yaml"; }
    of_group() { [ "$(on "kermanich node list --json" | json "sum(n['state'] == 'ready' and n['name'].startswith('$RUN-') for n in d)")" = "$1" ]; }
    count() { [ "$(machines installation | wc -w | tr -d ' ')" = "$1" ]; }
    size 2
    check "the writer gets the rights for the role of the machines" connect group --write --from /root/targets/group
    check "it is applied" apply group
    # What only AWS can say: that the signed call counts, and that the session is named after the instance.
    check "both joined by themselves" until_ok 1200 of_group 2
    check "and the group is ready" until_ok 300 ready /group
    check "the same files again change nothing" on "kermanich plan /root/targets/group"
    if has volume; then
        say "== volume: a disk of EBS that follows its program between these two machines, less than 0.05 dollars"
        volume_moves
    fi
    size 1; apply group >/dev/null
    check "one goes without a signature" until_ok 1200 count 1
    check "and the other one works" of_group 1
fi

if has wayin; then
    say "== wayin: a balancer in front of the member, about 0.04 dollars an hour"
    target wayin
    read -r a b _ <<<"$SUBNETS"
    name=; [ -n "${ZONE:-}" ] && name=$(printf -- '---\nkind: Domain\nname: shop\nspec:\n  dnsName: %s\n  visibility: public\n  class: aws\n  to: Entry/public\n  aws: {zone: %s}\n  certificate: {from: acme, authority: letsencrypt-staging, agreeToTerms: true}\n' "${NAME:?a name in ZONE}" "$ZONE")
    printf 'kind: Entry\nname: public\nspec:\n  class: aws\n  aws:\n    vpc: %s\n    subnets: [%s, %s]\n    machines: [%s]\n%s\n' "$NET" "$a" "$b" "$GROUP" "$name" | on "cat > /root/targets/wayin/all.yaml"
    check "the writer gets the rights" connect wayin --write --from /root/targets/objects --from /root/targets/wayin
    check "it is applied" apply wayin
    check "and ready" until_ok 1500 ready /wayin
    address=$(on "kermanich get Entry/public -n /wayin --json" | json 'd["status"]["address"]')
    answers() { curl -q -sS --max-time 5 -o /dev/null -w '%{http_code}\n' "http://$address/" | grep -q '[1-5][0-9][0-9]'; }
    check "our proxy answers through it" until_ok 600 answers
    [ -z "$name" ] || check "and under its name, with a certificate of the test authority" until_ok 600 says "issuer:.*staging" curl -q -sSk --max-time 5 -v "https://$NAME/"
fi

if has database; then
    say "== database: the smallest PostgreSQL of RDS, about 0.02 dollars an hour, 15 minutes to make"
    target database
    read -r a b _ <<<"$SUBNETS"
    sed "s/@A@/$a/; s/@B@/$b/; s/@RUN@/$RUN/" "$HERE/database.yaml" | on "cat > /root/targets/database/all.yaml"
    check "the writer gets the rights" connect database --write --from /root/targets/database
    check "it is applied" apply database
    check "and ready" until_ok 2400 ready /database
    check "the same files again change nothing" on "kermanich plan /root/targets/database"
    on "echo 'retire: true' >> /root/targets/database/target.yaml; rm /root/targets/database/all.yaml; kermanich apply /root/targets/database" >/dev/null 2>&1
    sleep 120
    check "without a signature it stays" aws rds describe-db-instances --db-instance-identifier "$RUN"
fi
