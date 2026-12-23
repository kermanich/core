#!/bin/bash
# Takes away everything of one run of run.sh, when that one was cut off: the computer slept, the window was closed.
#   ACCOUNT=<its 12 digits> ./clean.sh trial-<number> [folder with kermanich-aws-empty for this computer, and aws.types]
# It needs `aws` with the same login as run.sh, and nothing from that run: neither its machine nor its files.
# It can be run again at any time. It ends with 0 only when AWS shows nothing of that run any more.
set -uo pipefail
ACCOUNT=${ACCOUNT:?the account, 12 digits} RUN=${1:?trial-<number>, as run.sh has said it} REGION=${REGION:-eu-central-1} LEFT=0
export AWS_PAGER= AWS_DEFAULT_REGION=$REGION
[[ $RUN =~ ^trial-[0-9]+$ ]] || { echo "$RUN is no run of run.sh"; exit 1; }
[ "$(aws sts get-caller-identity --query Account --output text)" = "$ACCOUNT" ] || { echo "the login is not for the account ACCOUNT"; exit 1; }
say() { printf '%s  %s\n' "$(date +%T)" "$*" | sed "s/$ACCOUNT/<account>/g"; }
# An error of AWS is not "nothing is there".
ask() { aws "$@" --output text || { say "AWS did not answer: $1 $2" >&2; return 1; }; }
machines() { ask ec2 describe-instances --filters "Name=tag:kermanich:$1,Values=$RUN" 'Name=instance-state-name,Values=pending,running,stopping,stopped' --query 'Reservations[].Instances[].InstanceId'; }

say "== the member first, or it would make again what is deleted here"
r=$(ask ec2 describe-spot-instance-requests --filters 'Name=state,Values=open,active,disabled' "Name=launch.key-name,Values=kermanich-$RUN" --query 'SpotInstanceRequests[].SpotInstanceRequestId') || LEFT=1
[ -z "$r" ] || aws ec2 cancel-spot-instance-requests --spot-instance-request-ids $r >/dev/null
m="$(machines start) $(machines installation)" || LEFT=1
m=$(xargs <<<"$m")
if [ -n "$m" ]; then
    aws ec2 terminate-instances --instance-ids $m >/dev/null && aws ec2 wait instance-terminated --instance-ids $m
fi

say "== what kermanich made"
if [ -n "${2:-}" ]; then
    # The login goes from one program to the other through a pipe. It is in no file and in no output.
    aws configure export-credentials --format process |
        python3 -Ic 'import json,sys; d=json.load(sys.stdin); print(d["AccessKeyId"], d["SecretAccessKey"], d.get("SessionToken") or "")' |
        "$2/kermanich-aws-empty" --account "$ACCOUNT" --region "$REGION" --run "$RUN" --key /dev/stdin --delete 2>&1 | sed "s/$ACCOUNT/<account>/g"
    [ "${PIPESTATUS[*]}" = "0 0 0 0" ] || LEFT=1
else
    say "without the second argument only the stacks and the machine go. What else is there stands below"
fi
# These carry no mark: AWS has no tags for them, or not for every way that makes them. Their path or name has the run.
for p in $(ask iam list-instance-profiles --path-prefix "/kermanich/$RUN/" --query 'InstanceProfiles[].InstanceProfileName'); do
    for x in $(ask iam get-instance-profile --instance-profile-name "$p" --query 'InstanceProfile.Roles[].RoleName'); do aws iam remove-role-from-instance-profile --instance-profile-name "$p" --role-name "$x"; done
    say "      the instance profile $p"; aws iam delete-instance-profile --instance-profile-name "$p"
done
for x in $(ask iam list-roles --path-prefix "/kermanich/$RUN/" --query 'Roles[].RoleName'); do say "      the role $x"; aws iam delete-role --role-name "$x"; done
for x in $(ask ec2 describe-launch-templates --filters "Name=launch-template-name,Values=kermanich-$RUN" --query 'LaunchTemplates[].LaunchTemplateId'); do say "      the launch template $x"; aws ec2 delete-launch-template --launch-template-id "$x" >/dev/null; done
for x in $(ask ec2 describe-images --owners self --filters "Name=tag:kermanich:start,Values=$RUN" --query 'Images[].ImageId'); do say "      the image $x"; aws ec2 deregister-image --image-id "$x" >/dev/null; done
for x in $(ask ec2 describe-snapshots --owner-ids self --filters "Name=tag:kermanich:start,Values=$RUN" --query 'Snapshots[].SnapshotId'); do say "      the snapshot $x"; aws ec2 delete-snapshot --snapshot-id "$x"; done
for s in $(ask rds describe-db-snapshots --snapshot-type manual --query "DBSnapshots[?contains(DBSnapshotIdentifier, '$RUN')].DBSnapshotIdentifier"); do
    say "      the last snapshot $s"; aws rds delete-db-snapshot --db-snapshot-identifier "$s" >/dev/null
done

say "== the two stacks"
for s in access start; do
    s=kermanich-$RUN-$s
    aws cloudformation delete-stack --stack-name "$s"
    aws cloudformation wait stack-delete-complete --stack-name "$s" || { say "LEFT  the stack $s"; LEFT=1; }
done

say "== is anything there?"
look() { local what=$1 x; shift; x=$(ask "$@") || { LEFT=1; return; }; [ -z "$x" ] || [ "$x" = None ] || { say "LEFT  $what: $x"; LEFT=1; }; }
for t in start installation; do
    x=$(machines $t) || LEFT=1; [ -z "$x" ] || { say "LEFT  machines: $x"; LEFT=1; }
    look disks ec2 describe-volumes --filters "Name=tag:kermanich:$t,Values=$RUN" --query 'Volumes[].VolumeId'
    look addresses ec2 describe-addresses --filters "Name=tag:kermanich:$t,Values=$RUN" --query 'Addresses[].AllocationId'
    look "ways out" ec2 describe-nat-gateways --filter "Name=tag:kermanich:$t,Values=$RUN" 'Name=state,Values=pending,available,failed' --query 'NatGateways[].NatGatewayId'
    look networks ec2 describe-vpcs --filters "Name=tag:kermanich:$t,Values=$RUN" --query 'Vpcs[].VpcId'
done
look images ec2 describe-images --owners self --filters "Name=tag:kermanich:start,Values=$RUN" --query 'Images[].ImageId'
look "snapshots of images" ec2 describe-snapshots --owner-ids self --filters "Name=tag:kermanich:start,Values=$RUN" --query 'Snapshots[].SnapshotId'
look "launch templates" ec2 describe-launch-templates --filters "Name=launch-template-name,Values=kermanich-$RUN,kermanich-$RUN-member" --query 'LaunchTemplates[].LaunchTemplateId'
look "instance profiles" iam list-instance-profiles --path-prefix "/kermanich/$RUN/" --query 'InstanceProfiles[].InstanceProfileName'
look roles iam list-roles --query "Roles[?contains(RoleName, '$RUN')].RoleName"
look databases rds describe-db-instances --query "DBInstances[?contains(DBInstanceIdentifier, '$RUN')].DBInstanceIdentifier"
look snapshots rds describe-db-snapshots --snapshot-type manual --query "DBSnapshots[?contains(DBSnapshotIdentifier, '$RUN')].DBSnapshotIdentifier"
look balancers resourcegroupstaggingapi get-resources --resource-type-filters elasticloadbalancing --tag-filters "Key=kermanich:installation,Values=$RUN" --query 'ResourceTagMappingList[].ResourceARN'
# This list is late by some minutes and names things that are gone, so it does not count.
ask resourcegroupstaggingapi get-resources --tag-filters "Key=kermanich:installation,Values=$RUN" --query 'ResourceTagMappingList[].ResourceARN' | tr '\t' '\n' | grep . | while read -r x; do say "      AWS still lists $x"; done
[ $LEFT = 0 ] && say "nothing of $RUN is left" || say "something is left, or could not be seen. Run this again"
exit $LEFT
