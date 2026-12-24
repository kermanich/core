#!/bin/bash
# Runs in the test VM as root. Every step prints PASS or FAIL. The exit code is the number of failed steps.
set -uo pipefail
BIN=/opt/e2e R=/usr/local/lib/kermanich/restic/restic FAILED=0 T0=$SECONDS NS=/t
S3=https://s3.test:7443 KEYS=/root/login
export PATH=$PATH:/usr/local/bin LC_ALL=C.UTF-8 DEBIAN_FRONTEND=noninteractive
umask 077
say() { printf '%5d s  %s\n' $((SECONDS - T0)) "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
need() { local f=$FAILED; check "$@"; [ $FAILED = "$f" ] || { faults; exit $FAILED; }; }
faults() {
    k status 2>&1 | tail -30; k why Volume/uploads -n /t 2>&1 | tail -20
    journalctl --no-pager -n 60 -u kermanich-volume-backups -u kermanich-backup -u kermanich-node -u 'kermanich-*restic*' | cut -c1-300
}
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 1; done; }
k() { kermanich "$@"; }
word() { head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n'; echo; }
pid() { local p; for p in $(pgrep -x shop); do grep -qz "NAME=$1" "/proc/$p/environ" && echo "$p" && return; done; return 1; }
# Where the machine has the disk itself. In the copy the owners are other ones for the kernel.
data() { local i; i=$(k get "Volume/$1" -n "$NS" --json | grep -o '"id": *"[0-9a-z]*"' | head -1 | cut -d'"' -f4); [ -n "$i" ] && echo "/run/kermanich-node/volumes/vol-$i"; }
root_s3() { curl -q -sS --fail --max-time 20 --cacert /root/ca.pem --aws-sigv4 aws:amz:us-east-1:s3 --config /root/root-login "$@"; }

serve_s3() {
    systemd-run -q --unit test-s3 -p EnvironmentFile=/srv/s3/env $BIN/versitygw --port 127.0.0.1:7443 --iam-dir /srv/s3/iam \
        --cert /srv/s3/cert.pem --key /srv/s3/key.pem posix --versioning-dir /srv/s3/versions /srv/s3/objects
    until_ok 20 bash -c 'ss -Hltn "sport = :7443" | grep -q .'
}
# A server for the backups, with versions, and a login that cannot remove one for good. Every login is made here, goes
# straight into a file, and ends with this machine.
place() {
    grep -q s3.test /etc/hosts || echo '127.0.0.1 s3.test' >> /etc/hosts
    mkdir -p /srv/s3/{objects,versions,iam}
    # An authority of its own, and a certificate that it signs. One that signs itself is refused.
    openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj '/CN=authority of the test' -keyout /srv/s3/ca.key -out /root/ca.pem 2>/dev/null
    openssl req -newkey rsa:2048 -nodes -subj /CN=s3.test -keyout /srv/s3/key.pem -out /srv/s3/request 2>/dev/null
    openssl x509 -req -in /srv/s3/request -CA /root/ca.pem -CAkey /srv/s3/ca.key -days 2 -extfile <(echo 'subjectAltName=DNS:s3.test') -out /srv/s3/cert.pem 2>/dev/null
    word > /root/a; word > /root/b
    sed 's/^/ROOT_ACCESS_KEY=root\nROOT_SECRET_KEY=/' /root/a > /srv/s3/env
    sed 's/^/ADMIN_ACCESS_KEY=root\nADMIN_SECRET_KEY=/' /root/a > /srv/s3/admin
    sed 's/.*/user = "root:&"/' /root/a > /root/root-login
    sed 's/^/[default]\naws_access_key_id = home\naws_secret_access_key = /' /root/b > $KEYS
    serve_s3 || return 1
    systemd-run -q --wait -p EnvironmentFile=/srv/s3/admin $BIN/versitygw admin --allow-insecure --endpoint-url $S3 \
        create-user --access home --secret "$(cat /root/b)" --role user || return 1
    rm /root/a /root/b
    local rule='{"Version":"2012-10-17","Statement":[
        {"Effect":"Allow","Principal":{"AWS":["home"]},"Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::backup"},
        {"Effect":"Allow","Principal":{"AWS":["home"]},"Action":["s3:GetObject","s3:PutObject","s3:DeleteObject"],"Resource":"arn:aws:s3:::backup/*"}]}'
    root_s3 -X PUT $S3/backup && root_s3 -X PUT "$S3/backup?versioning=" --data '<VersioningConfiguration xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Status>Enabled</Status></VersioningConfiguration>' &&
        root_s3 -X PUT "$S3/backup?policy=" --data "$rule"
}

service() { # name, more lines of the volume
    cat <<Y
---
kind: Volume
name: $1
spec:
  size: ${SIZE:-2Gi}
${2:-}
---
kind: Service
name: $1
spec:
  copies: 1
  oneVersionOnly: true
  pod:
    containers:
      main:
        image: $IMAGE
        args: [serve]
        env: {NAME: $1}
        ports: {http: 8080}
        resources: {cpu: 50m, memory: 32Mi}
        checks: {ready: {http: /ready, every: 1s}}
  uses:
    - {ref: Volume/$1, at: /data}
Y
}
machine() {
    { apt-get -qq update; apt-get -qqy install lvm2 attr python3 curl openssl; } >/dev/null 2>&1
    vgcreate -q disks /dev/vdb >/dev/null || return 1
    systemd-run -q --unit test-registry $BIN/kerm-e2e registry $BIN/shop
    install -d -m 755 /etc/kermanich
    printf 'plainHttpRegistries: ["%s"]\nvolumeGroup: disks\n' "${IMAGE%%/*}" > /etc/kermanich/node.yaml
    # A release brings it. The programs of this test are none.
    install -D -m 755 $BIN/restic $R; chmod 755 /usr/local/lib/kermanich "${R%/*}"
}
install_all() {
    machine || return 1
    (umask 022; $BIN/kermanich setup --from $BIN --installation e2e | tail -3)
    until_ok 60 k status
}
apply() {
    mkdir -p /root/files; [ -s /root/files/target.yaml ] || printf 'target: %s\ninstallation: e2e\nnamespace: /t\n' "$(k id)" > /root/files/target.yaml
    cat > /root/files/all.yaml; k apply /root/files
}

# Everything that a file system knows about a file, one line each. The folder that ext4 makes itself does not count.
tree() {
    (cd "$1" && find . -path ./lost+found -prune -o -printf '%P|%y|%m|%U|%G|%T@|%n|%l|' \( -type f -printf '%s' -o -true \) -printf '\0' | sort -z | tr '\0\n' '\n?'
        find . -path ./lost+found -prune -o -type f -print0 | sort -z | xargs -0 -r sha256sum
        find . -path ./lost+found -prune -o -print0 | sort -z | xargs -0 -r getfattr -h -d -m - 2>/dev/null)
}
strange_files() {
    local d; d=$(data uploads); cd "$d" || return 1
    cp /root/marker plain; mkdir -p deep/er/est empty; head -c 5000000 /dev/urandom > deep/er/random
    truncate -s 200M sparse; printf end >> sparse; ln plain deep/hard; ln -s ../plain deep/soft; ln -s /nowhere broken
    printf x > $'line\nbreak'; printf x > 'größe und raum 文'; printf x > "$(printf 'bad\377name')"; mkfifo pipe
    install -m 4750 -o 1234 -g 4321 /dev/null suid; mkdir -m 1777 sticky; mkdir group; chown 5:6 group; chmod 2770 group; chmod 640 plain
    setfattr -n user.note -v hello plain
    # Lists of rights, for a file and for what will be made in a folder: user 1234 may do everything.
    local acl=0x0200000001000600ffffffff02000700d204000004000400ffffffff10000700ffffffff20000000ffffffff
    printf x > acl; setfattr -n system.posix_acl_access -v $acl acl; mkdir listed; setfattr -n system.posix_acl_default -v $acl listed
    # A program that may use ports below 1024.
    printf x > able; chown 7:7 able; setfattr -n security.capability -v 0x0100000200040000000000000000000000000000 able
    touch -d '1999-12-31 23:59:59.123456789' deep/er/random; touch -d 2001-02-03 deep/er; chown 77:88 .; chmod 751 .
    cd /; sync
}
# Of `uploads`, or of the one that is named.
field() { k get "Volume/$1" -n "$NS" --json | python3 -c 'import json,sys
v = json.load(sys.stdin); v = v[0] if isinstance(v, list) else v
print(v["status"].get(sys.argv[1], ""))' "$2"; }
line() { field "${1:-uploads}" backup; }
proven() { field "$1" backupTest | grep -q '^the backup of .* all equal'; }
backups() { find /srv/s3/objects/backup -path '*/volumes/*/snapshots/*' -type f 2>/dev/null | wc -l; }
# What two timers do, without waiting for them.
member() { systemctl reset-failed kermanich-backup kermanich-volume-backups; systemctl start kermanich-backup kermanich-volume-backups; }
at_least() { member; [ "$(backups)" -ge "$1" ]; }
seen() { member; line | grep -q 'the last good one is from'; }
repository() { local f; f=$(find /srv/s3/objects/backup -path '*/volumes/*/config' -type f | head -1); f=${f#/srv/s3/objects/}; echo "s3:$S3/${f%/config}"; }
# As a person without kermanich does it.
plain_restic() { AWS_SHARED_CREDENTIALS_FILE=$KEYS $BIN/restic --cacert /root/ca.pem --no-cache -r "$(repository)" --password-file /root/uploads-key/password-1 "$@"; }
take_key() { k backup key "Volume/$1" -n /t --to "/root/$1-key"; [ -s "/root/$1-key/README.txt" ]; }
page_restic() { (cd "$1" && AWS_SHARED_CREDENTIALS_FILE=$KEYS PATH=$BIN:$PATH bash -c "$(grep 'restore latest' README.txt | tail -1) ${2:-}"); }

setup_backup() {
    word > /root/marker; rm -rf /root/recovery /root/back
    # Not before the files are there.
    systemctl stop kermanich-volume-backups.timer
    k backup setup --to s3://backup/a --endpoint $S3 --ca /root/ca.pem --credentials $KEYS --key-file /root/recovery
    need "a place for backups is set up" [ $? = 0 ]
}
base() {
    local d p t; setup_backup
    service uploads '  backup: {every: 1h, keep: 7d}' | apply; need "files are applied" [ $? = 0 ]
    need "the program runs" until_ok 180 pid uploads
    need "files that are hard to copy" strange_files
    d=$(data uploads); p=$(pid uploads)
    t=$SECONDS
    need "the first backup is in the place" until_ok 300 at_least 1
    say "      it took $((SECONDS - t)) s"
    check "the program was not touched" [ "$(pid uploads)" = "$p" ]
    check "the core knows it" until_ok 200 seen
    say "      $(line)"
    check "nothing in the place can be read" bash -c "! grep -rqFf /root/marker /srv/s3/objects"
    check "it was brought back for trial, and all files are equal" until_ok 200 proven uploads
    say "      $(field uploads backupTest)"
    check "nor the disk of the trial" until_ok 60 bash -c "! lvs --noheadings -o lv_name | grep -q 'try'"
    check "no copy of the disk is left" until_ok 60 bash -c "! lvs --noheadings -o lv_name | grep -q 'snap-.*-0'"
    check "nothing of it runs any more" bash -c '! pgrep -x restic'
    # A person takes the way back with them, and signs that.
    rm -rf /root/uploads-key; take_key uploads
    check "without a signature there is no password" [ ! -e /root/uploads-key ]
    agree; need "with it there is" until_ok 90 take_key uploads
    check "the password is in no log" bash -c "[ -s /root/uploads-key/password-1 ] && ! journalctl --no-pager | grep -qFf /root/uploads-key/password-1"
    tree "$d" > /root/before
    plain_restic check --read-data > /root/check 2>&1; check "restic finds no fault, all data read" [ $? = 0 ]
    # Exactly the line of the page, with nothing of kermanich.
    page_restic /root/uploads-key > /root/restore 2>&1; check "the line for restic brings it back" [ $? = 0 ]
    mv /root/uploads-key/out /root/back
    # The files lie in the backup under this name.
    tree /root/back/data > /root/after
    if diff /root/before /root/after > /root/differs; then say "PASS  every file is the same"; else
        say "FAIL  files differ"; FAILED=$((FAILED + 1)); head -20 /root/differs; plain_restic ls latest | head -5; fi
    say "      sparse file: $(du -k "$d/sparse" | cut -f1) KiB before, $(du -k /root/back/data/sparse 2>/dev/null | cut -f1) after"
    systemctl start kermanich-volume-backups.timer
    [ $FAILED = 0 ] || { faults; tail -n 5 /root/check /root/restore; }
}

# The moment of the newest one, as `from` wants it.
newest() { k get "Volume/${1:-uploads}" -n "$NS" --json | python3 -c 'import json,sys
v = json.load(sys.stdin); v = v[0] if isinstance(v, list) else v
print((v["status"].get("backups") or [""])[0])'; }
RULE='  backup: {every: 1h, keep: 7d}'
again() { echo "  from: \"Volume/${2:-uploads}@backup/$1\""; }
# The open question about a volume. What a person types comes from the line `next:`.
question() { k why "Volume/$1" -n "$NS" | grep -o 'kermanich answer [0-9a-z-]*' | head -1 | cut -d' ' -f3; }
loses() {
    systemctl stop kermanich-node; umount "/run/kermanich-node/volumes/$1" 2>/dev/null; cryptsetup close "kermanich-$1" 2>/dev/null; lvremove -fq "disks/$1" > /dev/null
    check "the disk is gone" bash -c "! lvs disks/$1 2>/dev/null"
    systemctl start kermanich-node
}
working() { pgrep -f "^[^ ]*/restic .* $1 " > /dev/null; }
begins() { member; working backup; }
good() { member; line "$1" | grep -q 'the last good one is from' && [ -n "$(newest "$1")" ]; }
# Things that happen to a machine while it works. One and a half GiB, so that there is time for them.
trouble() {
    local at p old
    { service uploads "$RULE"; SIZE=4Gi service big "$RULE"; } | apply; need "a larger volume" until_ok 180 pid big
    p=$(pid big); head -c 1500000000 /dev/urandom > "$(data big)/random"; echo text > "$(data big)/text"; sync
    tree "$(data big)" > /root/before-big
    until_ok 300 begins; check "a backup of it is being made" working backup
    # The server does not answer for a while, in the middle of it.
    systemctl kill -s STOP test-s3; check "the program runs while the server hangs" [ "$(pid big)" = "$p" ]; sleep 40
    echo more > "$(data big)/more"; check "and it can write" grep -q more "$(data big)/more"; rm "$(data big)/more"; sync
    systemctl kill -s CONT test-s3
    # The same one goes on, with the files of its beginning.
    need "the backup is good in the end" until_ok 1500 good big
    say "      $(line big)"
    at=$(newest big)
    { service uploads "$RULE"; SIZE=4Gi service big "$RULE"; SIZE=4Gi service half "$(again "$at" big)"; } | apply
    until_ok 60 working restore; check "it is being brought back" working restore
    check "and a person can see that" until_ok 20 bash -c "kermanich why Volume/half -n /t | grep -q 'the files of backup .* come back'"
    # The agent ends in the middle of it.
    systemctl kill -s KILL kermanich-node; sleep 1; systemctl start kermanich-node
    check "no program has half a disk" bash -c '! grep -qsz NAME=half /proc/[0-9]*/environ'
    until_ok 60 working restore; systemctl restart kermanich-core
    need "it comes back whole after the agent and the core have started again" until_ok 900 pid half
    tree "$(data half)" > /root/after
    check "every file is the same" diff /root/before-big /root/after
    # The disk is lost. The program stops first, or the kernel would hold it.
    at=$(newest big); old=$(basename "$(data big)")
    { service uploads "$RULE"; SIZE=4Gi service big "$RULE" | sed 's/copies: 1/copies: 0/'; SIZE=4Gi service half "$(again "$at" big)"; } | apply
    until_ok 60 bash -c "! grep -qsz NAME=big /proc/[0-9]*/environ"; sleep 3
    loses "$old"
    need "kermanich asks a person" until_ok 200 bash -c "kermanich operations | grep -q create-empty && kermanich why Volume/big -n /t | grep -qF 'Volume/big@backup/$at'"
    k why Volume/big -n /t | head -5
    # One answer brings the same volume back, whatever ends in between.
    k answer "$(question big)" from-backup
    { service uploads "$RULE"; SIZE=4Gi service big "$RULE"; SIZE=4Gi service half "$(again "$at" big)"; } | apply
    until_ok 60 working restore; check "its files come back" working restore
    systemctl kill -s KILL kermanich-node; sleep 1; systemctl start kermanich-node
    check "no program has half a disk" bash -c '! grep -qsz NAME=big /proc/[0-9]*/environ'
    until_ok 60 working restore; systemctl restart kermanich-core
    need "the same volume is back" until_ok 900 pid big
    check "it has the same name on the machine" [ "$(basename "$(data big)")" = "$old" ]
    tree "$(data big)" > /root/after; check "every file is the same" diff /root/before-big /root/after
    # It counted once. What is lost next is asked about anew, and an empty disk has to do this time.
    { service uploads "$RULE"; SIZE=4Gi service big "$RULE" | sed 's/copies: 1/copies: 0/'; SIZE=4Gi service half "$(again "$at" big)"; } | apply
    until_ok 60 bash -c "! grep -qsz NAME=big /proc/[0-9]*/environ"; sleep 3; loses "$old"
    need "the next loss is a new question" until_ok 200 bash -c "kermanich why Volume/big -n /t | grep -q 'from-backup@'"
    sleep 20; check "nothing came back by itself" bash -c "! lvs disks/$old 2>/dev/null && ! pgrep -x restic"
    k answer "$(question big)" create-empty
    need "an empty disk is there" until_ok 120 lvs "disks/$old"
    [ $FAILED = 0 ] || faults
}
# All programs of kermanich are replaced while a backup is being made, and brought back while a disk is being filled.
upgrade() {
    local p f at next=/opt/next; mkdir -p $next
    { service uploads "$RULE"; SIZE=4Gi service moving "$RULE"; } | apply; need "a volume for the upgrade" until_ok 180 pid moving
    p=$(pid moving); head -c 1500000000 /dev/urandom > "$(data moving)/random"; sync; tree "$(data moving)" > /root/before-moving
    # Other programs of the same version: what follows after the end of a program does not matter to it.
    for f in kermanich kermanich-core kermanich-courier kermanich-node kermanich-hold kermanich-engine-postgres kermanich-ui; do
        { cat $BIN/$f; echo next; } > $next/$f; chmod 755 $next/$f
    done
    install -m 755 $BIN/restic $next/restic_0.20.0_linux_amd64
    need "a folder with the next programs" $next/kermanich upgrade pack $next
    # Without a place for the backup of the installation nothing begins. A reason goes past it.
    local up="timeout 900 $next/kermanich upgrade --from $next" config=/etc/kermanich/backup.yaml
    mv $config /root/config
    $up --plan > /root/upgrade 2>&1; check "the plan says that it would stop" grep -q "IT WOULD STOP" /root/upgrade
    $up --yes > /root/upgrade 2>&1 < /dev/null; check "it stops without a backup" [ $? != 0 ]
    check "and says how to go on" grep -q "without-backup" /root/upgrade
    check "nothing was changed" bash -c "cmp -s $BIN/kermanich-core /usr/local/lib/kermanich/kermanich-core && [ ! -e /usr/local/lib/kermanich/awaits.json ]"
    mv /root/config $config
    # One is made when there is none that is young enough. This one has to be, in a minute.
    need "a backup of the installation" bash -c 'kermanich backup now 2>/dev/null | tail -1 > /root/made; [ -s /root/made ]'
    until_ok 300 begins; systemctl kill -s STOP test-s3; check "a backup is being made" working backup
    # The look for the backup of the installation needs the server, and only for a moment.
    $up --yes > /root/upgrade 2>&1 < /dev/null & f=$!
    sleep 3; systemctl kill -s CONT test-s3
    check "it finds the good backup" until_ok 60 grep -q "The last good backup: " /root/upgrade
    systemctl kill -s STOP test-s3; (sleep 40; systemctl kill -s CONT test-s3) &
    wait $f; need "the upgrade goes through meanwhile" [ $? = 0 ]; wait
    check "the new programs are in place" cmp -s $next/kermanich-node /usr/local/lib/kermanich/kermanich-node
    check "the program was not started again" [ "$(pid moving)" = "$p" ]
    need "the backup is good in the end" until_ok 1500 good moving
    at=$(newest moving)
    { service uploads "$RULE"; SIZE=4Gi service moving "$RULE"; SIZE=4Gi service moved "$(again "$at" moving)"; } | apply
    until_ok 60 working restore; check "a disk is being filled" working restore
    timeout 900 kermanich upgrade back --yes > /root/back-again 2>&1 < /dev/null
    check "the way back goes through meanwhile" [ $? = 0 ]
    check "the programs from before are in place" cmp -s $BIN/kermanich-node /usr/local/lib/kermanich/kermanich-node
    need "the disk is filled in the end" until_ok 900 pid moved
    tree "$(data moved)" > /root/after; check "every file is the same" diff /root/before-moving /root/after
    check "the first program still runs, never started again" [ "$(pid moving)" = "$p" ]
    # Forward once more, now with a reason.
    mv $config /root/config
    $up --yes --without-backup "it's a \"test\", so \`nobody\` needs \$one" > /root/upgrade 2>&1 < /dev/null
    check "a reason goes past the backup" [ $? = 0 ]; mv /root/config $config
    check "the audit log has the reason" bash -c 'cat /var/lib/kermanich/log/* | grep -a "without a good backup" | grep -aqF "it'"'"'s a \"test\", so \`nobody\` needs \$one"'
    check "it is noted once, and nothing waits any more" bash -c '! grep -q without_backup /usr/local/lib/kermanich/awaits.json'
    timeout 900 kermanich upgrade back --yes > /root/back-again 2>&1 < /dev/null; check "and back" [ $? = 0 ]
    # As after a release whose backups are not trusted: it makes one itself.
    rm /var/lib/kermanich-backup.whole; kermanich backup list | wc -l > /root/backups-before
    $up --yes > /root/upgrade 2>&1 < /dev/null; check "it makes a backup and goes on" [ $? = 0 ]
    check "that backup is in the place" bash -c 'grep -q "the backup is good" /root/upgrade && [ "$(kermanich backup list | wc -l)" -gt "$(cat /root/backups-before)" ]'
    check "no copy of a disk is left" until_ok 300 bash -c "! lvs --noheadings -o lv_name | grep -qE 'try|snap-.*-0'"
    check "nothing of restic runs any more" until_ok 300 bash -c '! pgrep -x restic'
    [ $FAILED = 0 ] || { tail -n 30 /root/upgrade /root/back-again; faults; }
}
# A place that has lost something. The trial finds it, and so does the look at the place, and a person hears both.
proof() {
    local old new pack
    old=$(find /srv/s3/objects/backup -path '*/volumes/*/config' | sort)
    service bad "$RULE" | cat - <(service uploads "$RULE") | apply; need "one more volume" until_ok 180 pid bad
    head -c 30000000 /dev/urandom > "$(data bad)/random"; sync
    # Between the backup and its trial, which takes the core and the courier some moments.
    until_ok 300 bash -c 'systemctl reset-failed kermanich-backup kermanich-volume-backups; systemctl start kermanich-backup kermanich-volume-backups; [ "$(find /srv/s3/objects/backup -path "*/volumes/*/config" | wc -l)" -gt '"$(wc -l <<< "$old")"' ]'
    new=$(comm -13 <(echo "$old") <(find /srv/s3/objects/backup -path '*/volumes/*/config' | sort)); new=${new%/config}
    for _ in $(seq 3000); do [ -z "$(find "$new/snapshots" -type f 2>/dev/null)" ] || break; sleep 0.02; done
    systemctl kill -s STOP test-s3
    pack=$(find "$new/data" -type f -size +4M | head -1); rm "$pack"; systemctl kill -s CONT test-s3
    check "a part of the backup is lost" [ -n "$pack" ]
    check "the trial finds it" until_ok 300 bash -c "kermanich get Volume/bad -n /t --json | grep -q 'FAILED on'"
    say "      $(field bad backupTest)"
    check "and a person hears it" until_ok 90 bash -c "kermanich alert | grep -q 'the backup of /t/Volume/bad does not come back'"
    check "the snapshot and the disk of the trial are gone" until_ok 60 bash -c "! lvs --noheadings -o lv_name | grep -qE 'try|snap-.*-0'"
    # The look at the place comes 20 minutes after a backup, or later.
    k backup check Volume/uploads -n /t; k backup check Volume/bad -n /t
    until_ok 1500 bash -c 'systemctl start kermanich-volume-backups; kermanich get Volume/bad -n /t --json | grep -q "something is wrong with it"'
    check "the member finds it as well" bash -c 'kermanich get Volume/bad -n /t --json | grep -q "something is wrong with it"'
    say "      $(line bad)"
    check "the other volume is good" bash -c '! kermanich get Volume/uploads -n /t --json | grep -q "something is wrong"'
    k alert
    service uploads "$RULE" | apply; agree
    [ $FAILED = 0 ] || faults
}
# The memory that very many files need on the way back. 2.2 million fit into 2 GiB, which was the limit once, and 2.7
# million do not. Takes an hour or more, and 30 GiB of real disk.
many() {
    local d t r; rm -rf /root/peak /root/many-key; setup_backup
    cat > /root/make.py <<'P'
import os,sys
d,a,b=sys.argv[1],int(sys.argv[2]),int(sys.argv[3])
for i in range(a,b):
    p=f"{d}/{i//1000000}/{i//1000}"
    if i%1000==0: os.makedirs(p,exist_ok=True)
    with open(f"{p}/a file with a usual name {i}.txt","wb") as f: f.write(os.urandom(100))
P
    # The most that each restic has taken, once a second.
    systemd-run -q --unit test-peak bash -c 'while sleep 1; do for u in /sys/fs/cgroup/system.slice/*restic*; do [ -e $u/memory.stat ] && echo "$(sed -n "s/^anon //p" $u/memory.stat) $(basename $u) limit $(cat $u/memory.max)"; done; done >> /root/peak'
    peak() { sort -n /root/peak | awk '{m[$2]=$0} END {for (u in m) print "         most memory: " m[u]}'; : > /root/peak; }
    # The program first, and the backup when the files are there.
    SIZE=44Gi service many | apply; need "a volume for many files" until_ok 180 pid many
    d=$(data many); python3 /root/make.py "$d" 0 2200000; sync; df -i "$d" | tail -1
    SIZE=44Gi service many "$RULE" | apply
    need "a backup of 2.2 million files" until_ok 2400 good many
    check "they come back for trial" until_ok 2400 proven many
    say "      $(field many backupTest)"; peak
    python3 /root/make.py "$d" 2200000 2700000; sync; t=$SECONDS
    need "a backup of 2.7 million" until_ok 5400 bash -c "kermanich get Volume/many -n /t --json | grep -q ', 270[0-9]* files'"
    until_ok 600 good many; say "      $(line many)"; peak
    until_ok 60 bash -c '! pgrep -x restic'
    take_key many; agree; need "the password of its backups" until_ok 90 take_key many
    # Not ended by the kernel: it stands still, see `sdk/crates/gate/src/motion.rs`.
    check "with the old limit they do not come back" [ "$(alone $((2 << 30)) 600)" != 2700000 ]; peak
    many_back; peak
    systemctl stop test-peak; free -m | sed -n 2p
    [ $FAILED = 0 ] || faults
}
# All files of the newest backup of `many` onto a disk of their own, with this limit for memory and time. How many came?
alone() {
    local r; r=$(grep -o 's3:https://[^ ]*' /root/many-key/README.txt | tail -1)
    lvcreate -qy -V 44G --thinpool disks/pool -n alone > /dev/null
    mkfs.ext4 -qF /dev/disks/alone; mkdir -p /mnt/alone; mount /dev/disks/alone /mnt/alone
    systemd-run -q --wait --unit test-restic-alone -p MemoryMax=$1 -p MemoryHigh=$(($1 - $1 / 16)) -p RuntimeMaxSec=$2 -p MemorySwapMax=0 -p OOMScoreAdjust=1000 -E AWS_SHARED_CREDENTIALS_FILE=$KEYS \
        $BIN/restic --cacert /root/ca.pem --no-cache -r "$r" --password-file /root/many-key/password-1 restore latest --target /mnt/alone --sparse > /dev/null 2>&1
    echo "restic alone with $1 bytes: ended with $?" >&2
    find /mnt/alone -type f -size 100c | wc -l; umount /mnt/alone; lvremove -fq disks/alone > /dev/null
}
# Alone after a start of the VM: STEPS="up many_back". The limit is that of `BackupSource::limit`. The core refuses such a
# restore on a machine of 4 GiB, so restic does it alone here, and `bring` shows the whole way with fewer files.
many_back() {
    local at t n=2700000
    at=$(line many | grep -o '20[0-9]*-[0-9]*-[0-9]*T[0-9]*:[0-9]*:[0-9]*' | head -1)Z
    need "the last backup has $n files" bash -c '[[ $0 == *", $1 files"* ]]' "$(line many)" $n
    need "and it can be chosen" until_ok 900 bash -c "kermanich get Volume/many -n /t --json | tr -d ' \n' | grep -q 'backups\":\[\"$at'"
    { SIZE=44Gi service many "$RULE"; SIZE=44Gi service every "$(again "$at" many)"; } | apply > /root/said 2>&1
    check "the plan says that this machine is too small" grep -q "$n files back a machine needs .* Add a larger machine" /root/said
    t=$SECONDS; at=$(alone $((((64 << 20) + n * 1000) * 5 / 4)) 2400)
    check "with the new limit $at of $n files come back" [ "$at" = $n ]; say "      it took $((SECONDS - t)) s"
}
# What the test itself had started, after a start of the VM.
up() {
    pgrep -x versitygw > /dev/null || serve_s3
    systemctl is-active -q test-registry || systemd-run -q --unit test-registry $BIN/kerm-e2e registry $BIN/shop
}
# The core is away while a backup is made. What began goes on, and is not made twice.
away() {
    local d id; SIZE=4Gi service slow | apply; need "a volume that takes a while" until_ok 180 pid slow
    d=$(data slow); id=${d##*/vol-}; head -c 2500000000 /dev/urandom > "$d/random"; sync
    there() { find /srv/s3/objects/backup -path "*/volumes/$id/*/snapshots/*" -type f | wc -l; }
    SIZE=4Gi service slow "$RULE" | apply; need "its backup begins" until_ok 300 begins
    # Without that it can be over before the first word about it, which comes after ten seconds. And restic says nothing
    # before it has read the place, so some of it has to be there.
    until_ok 60 bash -c "find /srv/s3/objects/backup -path '*/volumes/$id/*/data/*' -type f | grep -q ."
    systemctl kill -s STOP test-s3
    check "the status says how far it is" until_ok 40 says slow 'One is being made: [0-9]* of [0-9]* files'; say "      $(line slow)"
    systemctl stop kermanich-core; check "it goes on without the core" working backup
    systemctl kill -s CONT test-s3
    check "and comes to an end" until_ok 900 bash -c "! pgrep -x restic"
    check "it is in the place" [ "$(there)" = 1 ]
    systemctl start kermanich-core
    need "the core hears of it later" until_ok 400 good slow
    say "      $(line slow)"
    check "it was made once" [ "$(there)" = 1 ]
    [ $FAILED = 0 ] || faults
}
# A namespace is deleted and made again. The new one reads nothing of the old one, until a person says so.
adopt() {
    local NS=/t/shop at F=/root/files/shop
    begin() { mkdir -p $F; printf 'name: shop\nid: %s\n' "$(k id)" > $F/namespace.yaml; }
    begin; service old > $F/all.yaml; k apply /root/files; need "a volume in a namespace of its own" until_ok 180 pid old
    echo "of the old one" > "$(data old)/word"; sync
    service old "$RULE" > $F/all.yaml; k apply /root/files; need "a backup of it" until_ok 400 good old
    at=$(newest old)
    rm -r $F; k apply /root/files; agree
    until_ok 60 bash -c '! grep -qsz NAME=old /proc/[0-9]*/environ'; k operate Volume/old destroy -n $NS; agree
    need "the namespace is gone" until_ok 300 bash -c '! kermanich get Namespace/shop -n /t'
    begin; printf 'kind: Config\nname: x\nspec: {empty: true}\n' > $F/all.yaml; k apply /root/files
    until_ok 60 k get Config/x -n $NS
    service new "$(again "$at" old)" > $F/all.yaml; k apply /root/files > /root/said 2>&1
    check "the new one reads nothing of it, and hears what to do" grep -q "kermanich backup adopt $NS" /root/said
    echo no | k backup adopt $NS --why "the same team" > /root/said 2>&1; cat /root/said
    k apply /root/files > /dev/null 2>&1; check "a wrong word gives nothing" absent Volume/new $NS
    echo $NS | k backup adopt $NS --why "the same team"; k apply /root/files
    need "a disk comes back from the old backup" until_ok 300 pid new
    check "with its files" grep -qx "of the old one" "$(data new)/word"
    [ $FAILED = 0 ] || faults
}
waiting() { k operations | awk '$4 == "Waiting" {print $1}'; }
# A person signs everything that waits, with a key of this test.
agree() {
    [ -s /root/sign ] || { ssh-keygen -q -t ed25519 -N '' -C test -f /root/sign; k approver add test /root/sign.pub --software > /dev/null; }
    until_ok 60 bash -c 'kermanich operations | grep -q " Waiting "'; k approve $(waiting) --key /root/sign --yes > /dev/null
}
absent() { ! k get "$1" -n "${2:-/t}" > /dev/null 2>&1; }
# What is on the disk that will die, and of when its newest backup is.
lastwords() { check "nothing is newer than the backup" is_same uploads; newest > /root/moment; sync; }
# The machine was off, and there is a new empty disk in the place of the old one. Same machine, same agent.
newdisk() {
    local at; at=$(cat /root/moment)
    check "the old disk is gone" bash -c '! vgs disks > /dev/null 2>&1 && ! blkid /dev/vdb'
    systemctl is-active -q test-s3 || need "the server for backups runs again" serve_s3
    systemctl is-active -q test-registry || systemd-run -q --unit test-registry $BIN/kerm-e2e registry $BIN/shop
    need "the control plane is back" until_ok 120 k status
    # It lay below /run. Nothing can come back without it.
    check "the courier has the login of the place again" until_ok 60 test -s /run/kermanich-backup/login
    vgcreate -qy disks /dev/vdb > /dev/null
    need "kermanich asks a person" until_ok 300 bash -c "kermanich why Volume/uploads -n /t | grep -qF 'Volume/uploads@backup/$at'"
    # With a new name.
    { service uploads "$RULE" | sed 's/copies: 1/copies: 0/'; service second "$(again "$at")"; } | apply
    check "it comes back under a new name" until_ok 90 pid second
    check "every file is the same" is_same second
    # And the same volume, with one answer.
    k answer "$(question uploads)" from-backup
    { service uploads "$RULE"; service second "$(again "$at")"; } | apply
    if ! until_ok 300 pid uploads; then k why Volume/uploads -n /t | head -6; fi
    check "the lost one comes back under its own name" pid uploads
    check "every file is the same" is_same uploads
    [ $FAILED = 0 ] || faults
}
is_same() { tree "$(data "$1")" > /root/after && diff /root/before /root/after > /root/differs; }
says() { k get "Volume/$1" -n /t 2>&1 | grep -q "$2"; }
# A new disk begins with the files of the backup. Before that no program sees it.
bring() {
    local at t; at=$(newest); need "the status names the backup" [ -n "$at" ]
    { service uploads "$RULE"; service again '  from: "Volume/uploads@backup/2020-01-01T00:00:00Z"'; } | apply > /root/said 2>&1
    check "a moment without a backup is refused, and the newest is named" grep -q "$at" /root/said
    # The server is away at first.
    systemctl kill -s STOP test-s3
    { service uploads "$RULE"; service again "$(again "$at")"; } | apply
    sleep 20
    check "without the server there is no disk" bash -c '! lvs --noheadings -o lv_name disks | grep -qx " *vol-$0"' "$(basename "$(data again)" | cut -c5-)"
    check "nor a program" bash -c '! grep -qsz NAME=again /proc/[0-9]*/environ'
    k get Volume/again -n /t | sed -n '/^status/,$p'
    systemctl kill -s CONT test-s3; t=$SECONDS
    need "the program runs with the new disk" until_ok 600 pid again
    say "      it took $((SECONDS - t)) s"
    if is_same again; then say "PASS  every file came back as it was"; else
        say "FAIL  files differ"; FAILED=$((FAILED + 1)); head -20 /root/differs; fi
    say "      sparse file: $(du -k "$(data again)/sparse" | cut -f1) KiB"
    check "nothing of it runs any more" bash -c '! pgrep -x restic'
    check "the first one is as it was" is_same uploads
    [ $FAILED = 0 ] || faults
}

held() { k status | grep -q 'backup release'; }
# The last backup of the installation from before the first one of the volume: with its password, and without a word of the
# backups that came later.
before_all() {
    local first; first=$(find /srv/s3/objects/backup -path '*/volumes/*/snapshots/*' -type f -printf '%T@ %p\n' | sort -n | head -1 | cut -d' ' -f2-)
    [ -n "$first" ] && find /srv/s3/objects/backup -name '*.kermbackup' -type f ! -newer "$first" -printf '%f\n' | sort | tail -1
}
in_a() { (cd /srv/s3 && find objects/backup/a versions -type f -printf '%p %s %T@\n' | grep -v '/b/' | sort); }
there_in() { member; find "/srv/s3/objects/backup/$1" -path '*/volumes/*/snapshots/*' -type f | grep -q .; }
knows() { member; [ "$(newest)" = "$(cat /root/moment)" ]; }
# The installation from before was only cut off: it makes backups in the old place all the time, with its own password.
other_goes_on() {
    mkdir -p /root/other/data; : > /root/other/made
    cat > /root/other/run <<'X'
while [ ! -e /root/other/stop ]; do
    date +%s%N > /root/other/data/file
    AWS_SHARED_CREDENTIALS_FILE=$KEYS "$BIN/restic" --cacert /root/ca.pem --no-cache -r "$PLACE" --password-file /root/uploads-key/password-1 \
        --json backup --host kermanich /root/other/data 2>> /root/other/errors | sed -n 's/.*"snapshot_id":"\([0-9a-f]*\)".*/\1/p' >> /root/other/made
    sleep 5
done
X
    systemd-run -q --unit test-other -E KEYS=$KEYS -E BIN=$BIN -E PLACE="$1" bash /root/other/run
}
made_by_other() { [ "$(wc -l < /root/other/made)" -ge "$1" ]; }
other_stops() { touch /root/other/stop; until_ok 60 bash -c '! systemctl is-active -q test-other'; }
# Everything that was there is there as it was. What is new are backups of the other one, and each of them is still there.
only_other() {
    in_a > /root/a-after
    comm -23 /root/a-before /root/a-after | grep . && return 1
    comm -13 /root/a-before /root/a-after | grep '\.kermbackup' && return 1
    comm -13 /root/a-before /root/a-after | sed -n 's|^objects/.*/snapshots/\([0-9a-f]*\) .*|\1|p' | sort > /root/other/there
    diff <(sort /root/other/made) /root/other/there
}
early() {
    local name dead old; name=$(before_all)
    need "there is a backup from before the first one of the volume" [ -n "$name" ]
    grep -q s3.test /etc/hosts || echo '127.0.0.1 s3.test' >> /etc/hosts
    # Of Git only the ID of the namespace is needed, and it is still the same.
    find /root/files -type f ! -name target.yaml -delete; need "the server for backups runs here" serve_s3
    in_a > /root/a-before
    (umask 022; $BIN/kermanich setup --from $BIN --installation e2e --restore s3://backup/a --backup "$name" --endpoint $S3 \
        --ca /root/ca.pem --credentials $KEYS < /root/recovery | tail -3)
    need "the installation is back, and does nothing yet" until_ok 60 held
    check "it does not know that the volume has backups" [ -z "$(newest)" ]
    dead=$(k backup release --why gone 2>&1 | sed -n 's/.*--dead \([^ ]*\).*/\1/p' | head -1)
    k backup release --why "the machine is gone" --dead "$dead"; need "it works again" [ $? = 0 ]
    # Nobody has set up a place yet. It reads from the one that it came from.
    need "it finds the backups that it did not know" until_ok 300 knows
    old=$(repository); other_goes_on "$old"
    need "the installation from before is alive, and still writes there" until_ok 60 made_by_other 2
    check "the question says from when the backup is" until_ok 60 bash -c "kermanich why Volume/uploads -n /t | grep -qF 'from-backup@$(cat /root/moment)'"
    k why Volume/uploads -n /t | head -6
    k answer "$(question uploads)" from-backup
    service uploads '  backup: {every: 1h, keep: 7d}' | apply
    until_ok 300 pid uploads || k why Volume/uploads -n /t | head -6
    check "the volume comes back from one of them" pid uploads
    check "every file is the same" is_same uploads
    k backup setup --to s3://backup/a --endpoint $S3 --ca /root/ca.pem --credentials $KEYS --key-file /root/recovery-2 > /root/said 2>&1
    check "the old place itself is refused for new ones" grep -q 'another installation may still write' /root/said
    check "and nobody got a key for it" [ ! -e /root/recovery-2 ]
    k backup setup --to s3://backup/b --endpoint $S3 --ca /root/ca.pem --credentials $KEYS --key-file /root/recovery-2
    need "backups go to a new place" [ $? = 0 ]
    check "the volume gets new ones there" until_ok 600 there_in b
    # Now both places are in use.
    service second "$(again "$(cat /root/moment)")" | cat - <(service uploads '  backup: {every: 1h, keep: 7d}') | apply
    check "another one still comes from the old place" until_ok 300 pid second
    check "every file is the same" is_same second
    k backup forget-old > /root/said 2>&1; check "it says who has backups there" grep -q '/t/Volume/uploads' /root/said
    k backup forget-old --yes; check "with --yes it is not read any more" [ ! -e /etc/kermanich/backup-old.yaml ]
    member; until_ok 60 made_by_other $(($(wc -l < /root/other/made) + 2)); member
    check "the other one could write all the time" other_stops
    say "      it made $(wc -l < /root/other/made) backups meanwhile"
    check "only the other one has changed anything in the old place" only_other
    AWS_SHARED_CREDENTIALS_FILE=$KEYS $BIN/restic --cacert /root/ca.pem --no-cache -r "$old" --password-file /root/uploads-key/password-1 check --read-data > /root/check 2>&1
    check "restic finds no fault in it, all data read" [ $? = 0 ]
    [ $FAILED = 0 ] || faults
}

IMAGE=$($BIN/kerm-e2e image $BIN/shop)
# After KEEP=1 the steps alone can run again: STEPS="base bring" AGAIN=1 bash /opt/e2e/inside.sh
[ -z "${NEW:-}" ] || need "packages and a disk" machine
[ -n "${AGAIN:-}${NEW:-}" ] || need "packages, a disk and the installation" install_all
[ -n "${AGAIN:-}${NEW:-}" ] && [ -d /srv/s3 ] || need "an S3 server with versions" place
for s in ${STEPS:-base bring trouble upgrade}; do $s; done
exit $FAILED
