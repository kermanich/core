# shellcheck shell=bash
# Sourced by inside.sh: files on an NFS server that is another machine. nfs-run.sh cuts its power between the parts.
SERVER=$(cat /opt/e2e/server)
folder() { printf 'kind: Volume\nname: %s\nspec:\n  mode: shared\n  nfs: {server: %s, path: %s}\n---\n' "$1" "$SERVER" "$2"; }
# with <volume> [more of the use]
with() { printf '  uses:\n    - {ref: Volume/%s, at: /data%s}\n' "$1" "${2:-}"; }
app() { service "$1" "$(image)" "" "$(with "$2" "${3:-}")" > "$WORK/targets/t/$1.yaml"; }
mounts() { grep -c ' - nfs4 ' /proc/self/mountinfo; }
reaches() { nsenter -t "$1" -n timeout 3 bash -c "</dev/tcp/$SERVER/2049" 2>/dev/null; }
# So many deletes in one hour wait for a person. Here that is a key of the test.
allow() { local o; for o in $(k status | grep -o 'kermanich approve op-[a-z0-9]*' | awk '{print $3}' | sort -u); do k approve "$o" --yes --key /root/approver; done; }
gone() { allow; local o; for o in "$@"; do no k get "$o" -n /t || return 1; done; }
nfs() {
    ssh-keygen -q -t ed25519 -N '' -f /root/approver; k approver add root /root/approver.pub --software >/dev/null
    folder photos /srv/photos > $WORK/targets/t/photos.yaml
    app one photos; app two photos; app reader photos ', readOnly: true'
    k plan $WORK/targets/t > /root/plan.txt 2>&1
    check "nfs: the plan says what it is not" grep -q "no encryption, snapshots or backup" /root/plan.txt
    commit "Files on a server"
    check "nfs: three copies run at once" until_ok 120 eval 'ask one /ready && ask two /ready && ask reader /ready'
    ask one /uploads -X POST --data "from one" >/dev/null
    check "nfs: the second reads what the first wrote" until_ok 10 is two "from one"
    ask two /uploads -X POST --data "from two" >/dev/null
    check "nfs: and the other way round" until_ok 10 is one "from two"
    check "nfs: the reader reads" until_ok 10 is reader "from two"
    check "nfs: and cannot write" no ask reader /uploads -X POST --data "from the reader"
    check "nfs: nothing changed" is one "from two"
    check "nfs: settles" all_settled
    check "nfs: (control) the machine reaches the server" reaches 1
    check "nfs: a copy does not reach it by itself" no reaches "$(pid one)"

    # A server that keeps every user apart would make files that nobody else can use.
    folder apart /srv/apart > $WORK/targets/t/apart.yaml; app wrong apart
    folder none /srv/none > $WORK/targets/t/none.yaml; app missing none
    commit "Two that cannot work"
    check "nfs: an export that keeps users apart is refused, with the reason" until_ok 90 says Service/wrong all_squash
    check "nfs: a folder that is not exported is named" until_ok 90 says Service/missing "did not give /srv/none"
    rm $WORK/targets/t/{apart,wrong,none,missing}.yaml; commit "Without them"
    check "nfs: they go" until_ok 90 gone Service/wrong Service/missing
    check "nfs: settles again" all_settled
}
nfs_down() {
    # This one waits in the kernel, and comes back with its answer when the server does.
    local p; p=$(pid one)
    nohup nsenter -t "$p" -n curl -q -sS --fail --max-time 900 http://127.0.0.1:8080/uploads -X POST --data "through the outage" \
        > /root/late.out 2> /root/late.err & echo $! > /root/late.pid
    sleep 5
    check "nfs: (control) the write waits" kill -0 "$(cat /root/late.pid)"
    service beside "$(image)" > $WORK/targets/t/beside.yaml; rm $WORK/targets/t/two.yaml; app late photos
    local t=$SECONDS; commit "While the server is away"
    check "nfs: another copy starts meanwhile" until_ok 60 ask beside /ready
    check "nfs: a copy with the folder goes meanwhile" until_ok 120 gone Service/two
    check "nfs: its program as well" no pid two
    say "      after $((SECONDS - t)) s"
    check "nfs: a new one says who does not answer" until_ok 120 says Service/late "did not answer"
    check "nfs: the agent answers" until_ok 10 k status
    check "nfs: only the write of the first still waits" kill -0 "$(cat /root/late.pid)"
    check "nfs: the program was not started again" test "$p" = "$(pid one)"
}
nfs_up() {
    check "nfs: the write that waited is done, without an error" until_ok 300 no kill -0 "$(cat /root/late.pid)"
    check "nfs: and nothing was said about it" test ! -s /root/late.err
    check "nfs: it is there" until_ok 60 is reader "through the outage"
    check "nfs: the one that waited for the server runs" until_ok 180 is late "through the outage"
    check "nfs: settles after the outage" all_settled
    rm $WORK/targets/t/{one,late,reader,photos}.yaml; commit "Away with it"
    check "nfs: the volume goes" until_ok 120 gone Service/one Service/late Service/reader Volume/photos
    check "nfs: no mount is left" until_ok 60 no mounts
    check "nfs: settles in the end" all_settled
}
