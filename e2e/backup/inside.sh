#!/bin/bash
# Runs in a test VM as root: backup.sh before|after <image>. The functions come from build 1.
set -uo pipefail
what=$1 image=$2
set -- /opt/e2e/bin "$image" true
source <(sed '/^say "\$FAILED failed"/,$d' /opt/e2e/inside.sh)
held() { k status | grep -q 'backup release'; }
lost_disks() { k status | grep 'DataMissing\|kermanich answer' | grep -o 'kermanich answer [0-9a-z-]*' | cut -d' ' -f3 | grep .; }
facts() { k get --json 2>/dev/null | python3 -c '
import json,sys
for o in json.load(sys.stdin): print(o.get("namespace"), o.get("kind"), o.get("name"), o.get("id"))' | sort; }
secret() { web /secret; }

before() {
    step1; step2
    mkdir -p /srv/backups
    k backup setup --to /srv/backups --same-disk --key-file /root/recovery; check "a backup is set up and made" [ $? = 0 ]
    check "a second one is not needed" [ -z "$(k backup now --if-changed 2>/dev/null)" ]
    plant; all_settled
    check "after a change there is another one" [ -n "$(k backup now --if-changed)" ]
    check "it opens with the key, and not without" bash -c '
        kermanich backup check < /root/recovery && ! echo 0000 | kermanich backup check 2>/dev/null'
    check "no secret is readable in it" bash -c "! grep -rqF '$MARKER' /srv/backups"
    check "the same disk is refused" bash -c "! kermanich backup setup --to /srv/backups 2>/dev/null"
    mv /srv/backups /srv/away; mkdir /srv/backups
    check "a disk that is not mounted gets no backup" bash -c "! kermanich backup now 2>/dev/null && [ -z \"\$(ls -A /srv/backups)\" ]"
    check "doctor says that it failed" bash -c "kermanich doctor | grep -i backup | grep -vq '^ok'"
    rmdir /srv/backups; mv /srv/away /srv/backups; k backup now >/dev/null
    check "doctor knows it" bash -c "kermanich doctor | grep -q 'ok *backup'"
    cp /root/marker /root/facts; facts >> /root/facts
    sed -n '2,$p' /root/facts
}
after() {
    command -v git >/dev/null || { apt-get -qq update; apt-get -qqy install git python3; } >/dev/null 2>&1
    MARKER=$(head -1 /root/facts)
    # Settings of the machine itself are not in a backup: the person writes them again, as at the start.
    mkdir -p /etc/kermanich; echo "plainHttpRegistries: [\"${IMAGE%%/*}\"]" > /etc/kermanich/node.yaml
    local t=$SECONDS set="$BIN/kermanich setup --from $BIN --installation e2e --restore /srv/backups"
    check "a wrong key restores nothing" bash -c "! $set < /root/facts 2>/dev/null && [ ! -e /etc/kermanich/installation.yaml ]"
    # Cut off in the middle, twice. The same command goes on.
    for s in 8 12; do timeout -s KILL $s $set < /root/recovery >> $LOG/restore.txt 2>&1; echo "      cut off after $s s: $(tail -1 $LOG/restore.txt)"; done
    $set < /root/recovery; check "the restore ends ($((SECONDS - t)) s)" [ $? = 0 ]
    check "the core says that it holds back" until_ok 30 held
    diff <(sed 1d /root/facts) <(facts); check "every object is there with its old ID" [ $? = 0 ]
    sleep 45
    check "nothing is started before the release" [ "$(pgrep -fc kermanich-hold)" = 0 ]
    systemctl restart kermanich-core; sleep 5
    check "it still holds back after a restart" until_ok 30 held
    $BIN/kermanich setup --from $BIN; check "an ordinary setup changes nothing" [ $? = 0 ]
    check "a release needs a reason" bash -c "! kermanich backup release --why ' ' 2>/dev/null"
    check "a release names the machines first" bash -c "kermanich backup release --why gone 2>&1 | grep -q -- --dead"
    dead=$(k backup release --why gone 2>&1 | sed -n 's/.*--dead \([^ ]*\).*/\1/p' | head -1)
    k backup release --why "the machine was deleted" --dead "$dead"; check "released" [ $? = 0 ]
    k node list
    # The disks went with the machine. Every one is a question, and nobody answers it but a person.
    check "it asks about the lost disks" until_ok 200 lost_disks
    check "nothing starts with an empty disk by itself" bash -c '! pgrep -f "[p]ostgres -D" >/dev/null'
    for i in $(seq 60); do
        # A disk may start empty; a lost database is made again, empty, under its name.
        for q in $(lost_disks); do k answer "$q" create-empty 2>/dev/null || k answer "$q" recreate; done
        k status | grep -Eq "objects: ([0-9]+) of \1 ready" && break; sleep 5
    done
    check "the desired state is what Git says" bash -c "kermanich status | grep -q 'Applied'"
    k status
    check "the shop answers again" until_ok 300 web /ready
    check "it has the planted secret" until_ok 60 grep -rqsF "$MARKER" /run/kermanich-node
    sleep 60; k status; k get -n /shop
    check "a new order is stored" until_ok 120 web /orders -d after
    mkdir -p /srv/backups2
    check "the folder that it came from is refused" bash -c "kermanich backup setup --to /srv/backups --same-disk --key-file /root/recovery3 2>&1 | grep -q 'another installation may still write'"
    k backup setup --to /srv/backups2 --same-disk --key-file /root/recovery2; check "backups go on" [ $? = 0 ]
}
$what
say "$FAILED failed"
exit $FAILED
