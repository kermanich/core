#!/bin/bash
# Runs in one of the three test VMs as root: inside.sh <function> [arguments]. See run.sh.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) BIN=/opt/e2e/bin WORK=/root/shop LOG=/var/log/kerm-e2e
KEYS=/etc/kermanich/git
CA=/var/lib/kermanich-node/edge-ca.pem
export PATH=$PATH:/usr/local/bin
mkdir -p $LOG
k() { kermanich "$@"; }
until_ok() {
    local end=$((SECONDS + $1)); shift
    until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 1; done
}

tools() {
    command -v git python3 curl openssl ssh-keygen >/dev/null && return
    { apt-get -qq update && apt-get -qqy install git python3 curl openssl openssh-client; } >/dev/null 2>&1
    command -v git python3 curl openssl ssh-keygen >/dev/null
}
# The machine with the repositories, reached over SSH like a Git server somewhere.
git_server() {
    id git >/dev/null 2>&1 || useradd -m -s "$(command -v git-shell)" git
    install -d -o git -g git -m 700 /home/git/.ssh
    cat > /home/git/.ssh/authorized_keys
    chown git:git /home/git/.ssh/authorized_keys; chmod 600 /home/git/.ssh/authorized_keys
    install -d -o git -g git /srv/git
    for r in shop state; do
        [ -d /srv/git/$r.git ] || runuser -u git -- git init -q --bare -b main /srv/git/$r.git
    done
}
# Prints the line for the server: each installation has its own key for Git.
git_key() {
    install -d $KEYS
    [ -e $KEYS/key ] || ssh-keygen -q -t ed25519 -N '' -C "$1" -f $KEYS/key
    cat $KEYS/key.pub
}
setup() { # installation, address of the Git server
    ssh-keyscan -t ed25519 "$2" 2>/dev/null > $KEYS/known_hosts; [ -s $KEYS/known_hosts ] || return 1
    echo 'plainHttpRegistries: ["127.0.0.1:5555"]' > /etc/kermanich/node.yaml
    install -m 644 "$HERE/registry.py" "$HERE/load.py" /usr/local/lib/
    systemctl is-active -q e2e-registry || systemd-run -q --unit e2e-registry python3 /usr/local/lib/registry.py $BIN/web 5555
    "$BIN/kermanich" setup --from "$BIN" --installation "$1" --source "ssh://git@$2/srv/git/shop.git" || return 1
    local folders="targets/$1, targets/$1-data"
    local owner; owner=$(stat -c %U /var/lib/kermanich)
    chown -R "$owner" $KEYS
    cat > /etc/kermanich/sources.yaml <<Y
sources:
  - {repository: "ssh://git@$2/srv/git/shop.git", branch: main, folders: [$folders], key: $KEYS/key}
Y
    chmod 644 /etc/kermanich/sources.yaml
    until_ok 60 test -s /var/lib/kermanich/state.key.pub
}
public() { cat /var/lib/kermanich/state.key.pub; }
state() { # address of the Git server, then the `installations` on standard input
    [ -n "$1" ] || return 1
    { echo "repository: ssh://git@$1/srv/git/state.git"; echo "key: $KEYS/key"; echo "installations:"; cat
      echo "commits:"; echo "  - {repository: \"ssh://git@$1/srv/git/shop.git\", branch: main, key: $KEYS/key}"
    } > /etc/kermanich/state.yaml
    chmod 644 /etc/kermanich/state.yaml
    systemctl restart kermanich-core; until_ok 60 k status
}

# ---- the person who commits ----
first_commit() { # address of the Git server
    export GIT_SSH_COMMAND="ssh -i $KEYS/key -o UserKnownHostsFile=$KEYS/known_hosts"
    rm -rf $WORK; git clone -q "ssh://git@$1/srv/git/shop.git" $WORK 2>/dev/null || return 1
    git -C $WORK config user.email e2e@example.invalid; git -C $WORK config user.name e2e
    git -C $WORK config core.sshCommand "$GIT_SSH_COMMAND"
    git -C $WORK checkout -qB main
    cp -r "$HERE/repo/." $WORK
    sed -i "s|IMAGE|127.0.0.1:5555/web@$(python3 $HERE/registry.py $BIN/web)|" $WORK/packages/web/web.yaml
    rm -rf $WORK/targets/dev-data
    push "The first version"
}
has_commit() { [ -d $WORK ] && git -C $WORK rev-parse -q --verify HEAD >/dev/null; }
push() { git -C $WORK add -A && git -C $WORK commit -qm "$1" && git -C $WORK push -q origin main && git -C $WORK rev-parse HEAD; }
version() { # how, version
    git -C $WORK pull -q --rebase origin main
    sed -i "s/args: .*/args: [$1]/; s/VERSION: .*}/VERSION: \"$2\"}/" $WORK/packages/web/web.yaml
    push "Version $2: $1"
}
data() {
    git -C $WORK pull -q --rebase origin main
    case $1 in
        on) # A target of its own for each installation.
            local id; case $2 in dev) id=9 ;; eu) id=a ;; *) id=b ;; esac
            mkdir -p "$WORK/targets/$2-data"
            sed "s/^installation: .*/installation: $2/; s/^\(target: .*\).$/\1$id/" "$HERE/repo/targets/dev-data/target.yaml" > "$WORK/targets/$2-data/target.yaml"
            cp "$HERE/repo/packages/data/data.yaml" $WORK/packages/data/ ;;
        off) printf 'kind: Config\nname: left\nspec: {values: {a: b}}\n' > $WORK/packages/data/data.yaml ;;
    esac
    push "Data $1"
}
git_log() { git -C $WORK pull -q --rebase origin main; git -C $WORK log --format=%s -- targets; }
pin() { git -C $WORK pull -q --rebase origin main; grep -o 'commit: "*[0-9a-f]*' $WORK/targets/$1/target.yaml | grep -o '[0-9a-f]*$'; }

# ---- what is here ----
answers() { curl -q -sS --max-time 5 --cacert $CA --resolve web.test:443:127.0.0.1 https://web.test/; }
serves() { [ "$(answers)" = "$1" ]; }
load() { systemctl stop e2e-load 2>/dev/null; : > $LOG/load; systemd-run -q --unit e2e-load python3 /usr/local/lib/load.py $LOG/load $CA "$1"; }
# good and bad since the last time, and the lines with something bad
count() {
    awk '{g+=$2; b+=$3} $3>0 && n++<40 {print > "/dev/stderr"} END {print g+0, b+0}' $LOG/load; cp $LOG/load $LOG/load.$(date +%s); : > $LOG/load
}
# One signature for one loss: prints what went wrong, and fails with the number of it.
signatures() {
    local bad=0 ops a b ca cb sa
    no() { echo "WRONG: $*"; bad=$((bad + 1)); }
    ready() { k get Postgres/"$1" -n /data >/dev/null 2>&1; }
    [ -e /root/approver ] || ssh-keygen -q -t ed25519 -N '' -f /root/approver
    [ -e /root/stranger ] || ssh-keygen -q -t ed25519 -N '' -f /root/stranger
    k approver list | grep -q "^root " || k approver add root /root/approver.pub --software || no "the first approver was refused"
    ops=$(k status | grep -o 'kermanich approve op-[a-z0-9]*' | awk '{print $3}' | sort -u); read -r a b _ <<<"$(echo $ops)"
    ca=$(k approve "$a" --print | tail -1); cb=$(k approve "$b" --print | tail -1)
    k approve "$a" --yes --key /root/stranger && no "somebody unknown could approve"
    sa=$(k sign "$ca" --yes --key /root/approver) || no "signing failed"
    k approve "$b" --content "$cb" <<<"$sa" && no "a signature for $a worked for $b"
    k approve "$b" --content "$ca" <<<"$sa" && no "content of $a worked for $b"
    sleep 10; ready orders && ready invoices || no "a database is gone without its signature"
    k approve "$a" --content "$ca" <<<"$sa" || no "the right signature was refused"
    gone() { ! ready orders || ! ready invoices; }
    until_ok 180 gone || no "nothing went after the signature"
    sleep 20; { ready orders || ready invoices; } || no "both went with one signature"
    k approve "$a" --content "$ca" <<<"$sa" && no "the signature worked twice"
    k approve "$b" --yes --key /root/approver || no "the second one was refused"
    none() { ! ready orders && ! ready invoices; }
    until_ok 180 none || no "the second one did not go"
    return $bad
}
runs() { k workflow runs --json; }
"$@"
