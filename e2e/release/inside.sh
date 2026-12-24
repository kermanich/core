#!/bin/bash
# Runs in a test VM as root: inside.sh <step> <this release> <the next one>. run.sh calls it.
set -uo pipefail
step=$1 one=${2:-} two=${3:-} D=/opt/release bad=0 LOG=/root/release.log
export KERMANICH_MIRROR=http://127.0.0.1:8000
check() { # name, code, words, command…
    local name=$1 code=$2 words=$3 is=0 out; shift 3
    out=$("$@" 2>&1 </dev/null) || is=$?; printf '== %s: %s\n%s\n' "$name" "$is" "$out" >> $LOG
    if [ "$is" = "$code" ] && [[ "$out" == *"$words"* ]]; then echo "good  $name"
    else bad=$((bad + 1)); printf 'BAD   %s: code %s, expected %s and "%s"\n%s\n' "$name" "$is" "$code" "$words" "$(tail -25 <<< "$out")"; fi
}
yes_() { local n=$1; shift; check "$n" 0 "" "$@"; }
no() { local n=$1; shift; check "$n" 1 "" "$@"; }
# Without this one the rest of the step says nothing. Code 9: run.sh leaves out what needs this step, and goes on with the rest.
must() { local before=$bad; yes_ "$@"; [ "$bad" = "$before" ] || exit 9; }
lists() { cp $D/lists/"$1"/index.txt* $D/www/; }
version() { kermanich --version | sed 's/^kermanich //'; }
settled() { for _ in $(seq 60); do kermanich status --json 2>/dev/null | grep -q '"settled": *true' && return; sleep 3; done; kermanich status; return 1; }
# Not the word: "not ready" has it too.
is_ready() { kermanich get "$1" -n "$2" --json | grep -q '"ready": *true'; }
web() { systemctl is-active -q web || systemd-run -q --unit web --working-directory $D/www python3 -I -m http.server --bind 127.0.0.1 8000; sleep 1; }
# What a program of ours may leave behind in the kernel and on the disk.
traces() {
    ls -d /usr/local/lib/kermanich /var/lib/kermanich-node /var/lib/kermanich-ui /run/kermanich* /run/openbao /etc/tmpfiles.d/kermanich.conf \
        /etc/systemd/system/*kermanich* /etc/systemd/system/openbao* /usr/local/bin/kerm* /sys/fs/cgroup/kermanich* /var/lib/kermanich-uninstall /dev/mapper/kermanich* 2>/dev/null
    ip -br link | awk '$1 ~ /^(kerm|kc[0-9])/ {print "link " $1}'
    nft list tables 2>/dev/null | grep kermanich
    ip rule | grep -i 0x6b01; ip route show type unreachable
    pgrep -a kermanich; pgrep -a '^bao$'
    losetup -n -O BACK-FILE | grep kermanich
    systemctl list-units --all --no-legend 'kermanich*' 'openbao*'
    # The folder of the host that a test machine may have is not ours.
    grep kermanich /proc/self/mounts | grep -v ' 9p '
}
clean() { local t; t=$(traces); [ -z "$t" ] || { echo "$t"; return 1; }; }
usable() { curl -q -fsS -m 30 -o /dev/null http://deb.debian.org/debian/dists/trixie/InRelease && getent hosts deb.debian.org >/dev/null && [ "$(systemctl --failed --no-legend | wc -l)" = 0 ]; }
hello() { tar -xOf /usr/local/lib/kermanich/images.tar index.json | grep -o 'sha256:[0-9a-f]*'; }
# What everybody does first.
begins() {
    rm -rf /root/first; kermanich init /root/first --starter service --installation prod --name first && kermanich apply /root/first/targets/prod || return 1
    for _ in $(seq 60); do is_ready Service/first /first && return; sleep 3; done; kermanich why Service/first -n /first; return 1
}
# A name that people call. The proxy behind it is Envoy, and its image is not ours.
route() {
    mkdir -p /root/way; cat > /root/way/target.yaml <<'Y'
target: 01kczr4m7n2q9t5v8w3x6y1z0c
installation: prod
namespace: /way
Y
    cat > /root/way/all.yaml <<Y
kind: Service
name: web
spec:
  copies: 1
  ports:
    - {port: 80, to: http, protocol: http}
  pod:
    containers:
      main:
        image: ghcr.io/kermanich/hello@$(hello)
        env: {TEXT: from behind the proxy}
        user: 10001
        ports: {http: 8080}
        resources: {cpu: 50m, memory: 16Mi}
        checks: {ready: {http: /, every: 1s}}
---
kind: Route
name: web
spec: {hosts: [way.example.com], to: Service/web}
Y
    kermanich apply /root/way || return 1
    for _ in $(seq 60); do
        curl -q -sS -m 5 --fail --cacert /var/lib/kermanich-node/edge-ca.pem --resolve way.example.com:443:127.0.0.1 https://way.example.com/ | grep "from behind the proxy" && return; sleep 3
    done
    kermanich why Route/web -n /way; journalctl -u kermanich-node -n 30 --no-pager; return 1
}
# As the page for people who check it themselves says, with tools that are not ours.
by_hand() {
    cd $D/www/v"$one" && ssh-keygen -Y verify -f $D/keys/keys -I main -n release@kermanich -s release.txt.sig < release.txt &&
        sed -n 's/^file \([0-9a-f]*\) [0-9]* /\1  /p' release.txt | sha256sum -c --ignore-missing
}
# A program with a disk, so that there is something to lose.
program() {
    mkdir -p /root/files; cat > /root/files/target.yaml <<'Y'
target: 01kczr4m7n2q9t5v8w3x6y1z0b
installation: prod
namespace: /shop
Y
    cat > /root/files/all.yaml <<Y
kind: Volume
name: uploads
spec: {size: 256Mi}
---
kind: Service
name: keeper
spec:
  copies: 1
  pod:
    containers:
      main:
        image: ghcr.io/kermanich/hello@$(hello)
        env: {DATA: /data}
        user: 10001
        ports: {http: 8080}
        resources: {cpu: 50m, memory: 16Mi}
        checks: {ready: {http: /, every: 1s}}
  uses:
    - {ref: Volume/uploads, at: /data}
Y
    kermanich apply /root/files; for _ in $(seq 60); do is_ready Service/keeper /shop && return; sleep 3; done; kermanich why Service/keeper -n /shop; return 1
}

web
case $step in
installer)
    # The installer against made-up releases, also the part for servers.
    yes_ "every way of the installer" env SERVER=1 $D/release/test-installer.sh sh
    # It has remembered the numbers of made-up lists.
    rm -rf /var/lib/kermanich-releases /var/cache/kermanich
    check "a release can be checked without our programs" 0 ': OK' by_hand
    check "and it says who signed it" 0 'Good "release@kermanich" signature' by_hand;;
install)
    lists forged
    no "a list signed by a stranger" sh $D/www/install.sh --server --installation prod
    lists first
    check "a plan says what comes" 0 "setup --from" sh $D/www/install.sh --plan --server --installation prod
    yes_ "and changes nothing" test ! -e /var/cache/kermanich
    must "one command installs a server" sh $D/www/install.sh --server --installation prod
    must "it runs" settled
    must "it is this release" test "$(version)" = "$one"
    yes_ "setup again changes nothing" kermanich setup
    yes_ "restic for the backups of volumes is there" bash -c '/usr/local/lib/kermanich/restic/restic version | grep -q "^restic 0\.20\.0 "'
    # A release that was built without `types.zip` has none of them.
    if [ -e /usr/local/lib/kermanich/aws.types ]; then
        yes_ "the parts for AWS are there" test -x /usr/local/lib/kermanich/kermanich-broker-aws -a -x /usr/local/lib/kermanich/kermanich-engine-aws
        yes_ "and off, because no account is connected" bash -c '! systemctl is-active -q kermanich-broker-aws && ! systemctl is-active -q kermanich-engine-aws'
    fi
    check "nothing newer" 0 "" kermanich upgrade --check;;
upgrade)
    a=$(ls $D/www/v"$two"/kermanich-"$two"-linux-*.tar.gz | head -1)
    lists forged; no "an upgrade with the list of a stranger" kermanich upgrade --yes
    lists second; cp "$a" /root/good; printf x | dd of="$a" bs=1 seek=1000 conv=notrunc 2>/dev/null
    for f in $D/www/v"$two"/kermanich-"$two"-linux-*.tar.gz; do [ "$f" = "$a" ] || mv "$f" "$f.away"; done
    # Not only code 1: without a backup it would stop as well.
    check "a changed program is not taken" 1 "is not the file that was signed" kermanich upgrade --yes
    yes_ "the old release goes on" test "$(version)" = "$one"
    cp /root/good "$a"
    lists first; no "an older list than the one before" kermanich upgrade --check
    lists second; check "there is something newer" 0 "$two" kermanich upgrade --check
    # Production does not begin without a good backup.
    check "without a place for backups an upgrade stops" 1 "does not begin without a good backup" kermanich upgrade --yes
    yes_ "the old release goes on after that" test "$(version)" = "$one"
    yes_ "it runs as before" settled
    mkdir -p /var/backups/kermanich
    yes_ "a place for backups" kermanich backup setup --to /var/backups/kermanich --same-disk --key-file /root/recovery.key
    # Nobody has given this machine an address.
    must "one command upgrades" kermanich upgrade --yes
    must "it is the next release" test "$(version)" = "$two"
    yes_ "it runs" settled;;
addressed)
    # The same for a machine that was given an address at once. In `upgrade` it has none, and its core calls itself `local`.
    rm -rf /var/lib/kermanich-releases /var/cache/kermanich; lists first
    must "one command installs a server with an address" sh $D/www/install.sh --server --installation addressed --address 10.77.0.2
    must "it runs" settled
    must "it is this release" test "$(version)" = "$one"
    check "it knows its address" 0 "10.77.0.2" kermanich member list --json
    # Only a store with format 3 takes this role. An upgraded one refuses it until `upgrade finish` (e2e/upgrade/format.sh).
    yes_ "a new installation has the newest format" kermanich role grant kim tester -n /shop
    yes_ "and the role goes again" kermanich role revoke kim -n /shop
    lists second; kermanich node list >> $LOG 2>&1
    must "one command upgrades it, without a backup and with a reason" kermanich upgrade --yes --without-backup "nothing is on it yet"
    must "it is the next release" test "$(version)" = "$two"
    yes_ "it runs" settled
    yes_ "the audit log has the reason" grep -rqa "nothing is on it yet" /var/lib/kermanich/log;;
refuses)
    check "uninstall says what goes and what stays" 0 "It leaves" kermanich uninstall --plan
    check "nobody is here to say yes" 1 "Nothing was removed" kermanich uninstall
    systemctl stop kermanich-core
    check "a core that does not answer is no permission" 1 "nobody can tell" kermanich uninstall --yes
    systemctl start kermanich-core; yes_ "nothing was touched" settled;;
join)
    cp $D/lists/second/index.txt* $D/www/
    exec sh $D/www/install.sh --server --join "$one";;
known)
    yes_ "it runs" settled
    check "a machine that others know" 1 "still counts on this machine" kermanich uninstall --yes
    check "a statement does not help against that" 1 "still counts on this machine" kermanich uninstall --yes --last-machine
    yes_ "nothing was touched" settled;;
leaves)
    if [ "$(hostname)" = m1 ]; then grep '^installation' /etc/kermanich/installation.yaml > /root/before; fi
    # Pulled out in the middle, and told again.
    timeout -s KILL 3 kermanich uninstall --yes >> $LOG 2>&1
    p=/usr/local/lib/kermanich/kermanich; [ ! -x $p ] || cp $p /root/kermanich
    if [ -e /var/lib/kermanich-uninstall ]; then check "setup waits for the end of it" 1 "half taken off" /root/kermanich setup; fi
    if [ -e /usr/local/lib/kermanich ] || [ -e /var/lib/kermanich-uninstall ]; then yes_ "uninstall goes on after a cut" /root/kermanich uninstall --yes; fi
    yes_ "nothing runs and nothing is left behind" clean
    yes_ "the machine is usable" usable
    if [ "$(hostname)" = m1 ]; then
        yes_ "the only copy of the store stays" test -d /var/lib/kermanich -a -d /var/lib/openbao -a -d /etc/kermanich
        # On a computer with internet, for one without.
        kind=linux-$(dpkg --print-architecture) usb=/root/usb/v$two; lists second; rm -rf /root/usb
        check "no registry, and the folder has the rest" 1 "is complete except for this image" /root/kermanich release get "$two" --for "$kind" --to /root/usb --registry http://127.0.0.1:8000/none
        check "and says so" 0 "is not here, so no Route works" /root/kermanich release check "$usb"
        yes_ "a release for a machine without internet" /root/kermanich release get "$two" --for "$kind" --to /root/usb --backup-server
        yes_ "the S3 server for a backup server lies there too" compgen -G "$usb/versitygw_*"
        check "all of it is as it was signed" 0 "The image of the proxy is here, unchanged" /root/kermanich release check "$usb"
        # No way out: everything has to come from the folder. 100.64.0.0/10 are the programs on this machine.
        nft -f - <<< 'table inet away { chain out { type filter hook output priority 0; ip daddr != { 127.0.0.0/8, 10.77.0.0/24, 100.64.0.0/10 } drop; }; }'
        systemctl stop web
        yes_ "without internet, from a folder, the same installation goes on" env -u KERMANICH_MIRROR /root/kermanich setup --from "$usb"
        yes_ "it is the same one" diff /root/before <(grep '^installation' /etc/kermanich/installation.yaml)
        yes_ "it runs" settled
        # The image comes with the release. Nothing is asked from a registry.
        yes_ "without internet, the files to begin with run" begins
        yes_ "without internet, a Route is served" route
        nft delete table inet away
    else
        yes_ "no copy of the store stays" test ! -e /var/lib/kermanich -a ! -e /var/lib/openbao -a ! -e /etc/kermanich
        yes_ "no user of ours stays" bash -c '! grep -E "^(kermanich|openbao)" /etc/passwd'
    fi;;
everything)
    yes_ "a program with a disk runs" program
    check "its disk is a reason to refuse" 1 "volumes lie on this machine" kermanich uninstall --yes
    check "also for whoever says that there is no other machine" 1 "volumes lie on this machine" kermanich uninstall --yes --last-machine
    yes_ "it still runs" is_ready Service/keeper /shop
    rm -f /root/ann* /root/bob*; for k in ann bob; do ssh-keygen -q -t ed25519 -N '' -f /root/$k; done
    kermanich approver add ann /root/ann.pub --software >> $LOG 2>&1
    check "the store goes only with a signature" 3 "kermanich sign" kermanich uninstall --with-store --yes
    c=$(kermanich uninstall --with-store --yes 2>/dev/null | sed -n 's/.*--content \([^ ]*\) .*/\1/p')
    for k in ann bob; do yes_ "signed by $k" bash -c "kermanich sign '$c' --yes --key /root/$k > /root/$k.sig"; done
    check "the signature names the disk" 0 "Volume/" bash -c "kermanich sign '$c' --yes --key /root/ann"
    check "not with the key of a stranger" 1 "belongs to nobody" kermanich uninstall --with-store --yes --content "$c" --signature /root/bob.sig
    yes_ "nothing was touched" settled
    yes_ "with the signature of an approver everything goes" kermanich uninstall --with-store --yes --content "$c" --signature /root/ann.sig
    yes_ "nothing runs and nothing is left behind" clean
    yes_ "store, secrets and keys are gone" test ! -e /var/lib/kermanich -a ! -e /var/lib/openbao -a ! -e /etc/kermanich -a ! -e /etc/openbao
    yes_ "the machine is usable" usable
    yes_ "and takes a new installation" sh $D/www/install.sh --server --installation other
    yes_ "it runs" settled;;
*) echo "unknown step $step" >&2; exit 1;;
esac
[ $bad = 0 ]
