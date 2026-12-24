#!/bin/bash
# From an older version to this one as a person does it, back, and forward again, with pages that callers open all
# the time. Three members and a machine that only runs programs, which is off during the upgrade:
#   run.sh <folder with the Linux programs, kerm-e2e and acme-sim> <folder with the programs of the older version>
# The older folder also has `dist/`, from the source of that version (node/dist). VMs are clones of `kerm-base` with
# 2 GiB each; NAME is the beginning of their names. KEEP=1 leaves them. PLAIN=1 is for a version without `kermanich authority`: no
# common root and no acme-sim, only the upgrade itself. STANDBY=1: only new secrets and volumes while the core
# leads where OpenBao is a standby. STANDBY=2: a
# backup where OpenBao is cut off, by both versions, and restores on new machines. STANDBY=3: nine backups by the older
# version while everything is connected, each restored. PUBLISHED=1: see published.sh. What is
# shown here: README.md.
set -uo pipefail
OUT=$(cd "${1:?folder with the programs}" && pwd) OLD=$(cd "${2:?folder with the older programs}" && pwd)
NAME=${NAME:-kerm-upgrade} PLAIN=${PLAIN:-} FAILED=0 LAST=$(mktemp) ALL="1 2 3 4"
for f in "$OUT/kermanich" "$OUT/kerm-e2e" ${PLAIN:-"$OUT/acme-sim"} "$OLD/kermanich" "$OLD/kermanich-node" "$OLD/dist/kermanich-node.service"; do
    [ "$f" = "$PLAIN" ] || [ -f "$f" ] || { echo "$f is not there" >&2; exit 2; }
done
vm() { echo "$NAME-$1"; }
on() { local i=$1; shift; limactl shell --workdir / "$(vm "$i")" -- sudo bash -c "$*" 2> >(grep -v 'level=' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" > "$LAST" 2>&1; do [ $SECONDS -lt $end ] || { tail -3 "$LAST"; return 1; }; sleep 2; done; }
no() { ! "$@"; }
is() { local want=$1; shift; [ "$("$@")" = "$want" ]; }
json() { python3 -Ic "import json,sys; d=json.load(sys.stdin); print($1)"; }
start() { ${KERM_VM_START:-limactl --tty=false start} "$@" >/dev/null; }
end() { say "failed steps: $FAILED"; [ -n "${KEEP:-}" ] || for i in $ALL; do limactl delete -f "$(vm $i)" >/dev/null 2>&1; done; exit $((FAILED > 0)); }
must() { local before=$FAILED; check "$@"; [ $FAILED = "$before" ] || { say "without this the rest says nothing"; end; }; }

states() { on 1 'kermanich node list --json' | json '*sorted(n["name"]+"="+n["state"] for n in d)'; }
settled() { on 1 'kermanich status --json' | grep -q '"settled": *true'; }
votes() { on 1 'kermanich member list --json' | json 'sum(m["votes"] for m in d)'; }
# quiet I <command>: its words only if it fails
quiet() { local i=$1; shift; on $i "{ $*; } >/root/said 2>&1 || { tail -8 /root/said; false; }"; }
# refused I <word> <command>: it fails, and says this
refused() { local i=$1 word=$2; shift 2; ! on $i "$* >/root/said 2>&1" && on $i "grep -qi -- '$word' /root/said || { tail -5 /root/said; false; }"; }
accept() {
    local f end=$((SECONDS + 300))
    while [ $SECONDS -lt $end ]; do
        f=$(on 1 'kermanich node list --json' | json "next((n['fingerprint'] for n in d if n['name']=='$1' and n['state']=='joining'), '')" 2>/dev/null)
        [ -n "$f" ] && on 1 "kermanich node accept $1 '$f'" && return 0
        sleep 2
    done; return 1
}
# publish <files of kermanich>: the same commit on each member, because each has a repository of its own.
publish() {
    local text i; text=$(cat)
    for i in 1 2 3; do
        printf '%s\n' "$text" | on $i "set -e; cd /root/files; cat > targets/dev/all.yaml
sed -i \"s|IMAGE|\$(kerm-e2e image)|\" targets/dev/all.yaml
export GIT_AUTHOR_DATE=2026-12-20T00:00:00Z GIT_COMMITTER_DATE=2026-12-20T00:00:00Z
git add -A; git commit -qm '$1'; git push -q origin main" || return 1
    done
    on 1 'kermanich sync >/dev/null'
}

# ---- pages ----
HOST=shop.example.test DATA=/var/lib/kermanich-node
# page I <file with roots>: a caller who trusts only these opens the page of machine I
page() { on $1 "curl -q -sS --fail --max-time 5 -o /dev/null --cacert $2 --resolve $HOST:443:10.77.0.$1 https://$HOST/ready"; }
pages() { local file=$1 i; shift; for i in "$@"; do page $i "$file" || { echo "machine $i"; return 1; }; done; }
# Calls until the machine is off or `silence`: every line is the exit code of curl. 60 is a certificate that is not
# trusted, which is what a person would see as a warning.
calls() { on $1 "systemctl reset-failed test-calls 2>/dev/null; systemd-run --quiet --unit test-calls bash -c 'while :; do curl -q -s --max-time 5 -o /dev/null --cacert /root/before.pem --resolve $HOST:443:10.77.0.$1 https://$HOST/ready; echo \$? >> /root/calls; sleep 0.3; done'"; }
silence() { on $1 'systemctl stop test-calls'; }
warned() { on $1 'grep -c "^60$" /root/calls' || true; }
no_warnings() {
    local i bad=0 n
    for i in "$@"; do
        n=$(on $i 'wc -l < /root/calls'); say "      m$i: $n calls, $(on $i 'grep -vc "^0$" /root/calls') failed, $(warned $i) of them for the certificate"
        # 77: curl could not read the roots, so it checked nothing.
        [ "$n" -gt 20 ] && [ "$(on $i 'grep -cE "^(60|77)$" /root/calls' || true)" = 0 ] && [ $(($(on $i 'grep -vc "^0$" /root/calls') * 20)) -lt "$n" ] || bad=1
    done; [ $bad = 0 ]
}
authorities() { on 1 'kermanich authority --json' | json '*[str(a["number"])+("+" if a["signs"] else "-") for a in d]'; }
doctor() { on 1 "$1 doctor --json || true" | json "next((f['state']+': '+f['text']+' '+f['next'] for f in d if f['what']=='certificates of pages'), 'nothing')"; }
# rooted <what check takes>: only where there is one root for all machines
rooted() { [ -n "$PLAIN" ] || check "$@"; }
says() { [[ "$(doctor "$1")" == *"$2"* ]]; }

for i in $ALL; do
    limactl delete -f "$(vm $i)" >/dev/null 2>&1
    limactl --tty=false clone kerm-base "$(vm $i)" --memory $([ -n "${PUBLISHED:-}" ] && echo 3 || echo 2) --cpus 2 --network lima:user-v2 >/dev/null || exit 1
done
start $(for i in $ALL; do vm $i; done) || exit 1
for i in $ALL; do
    on $i "set -e
hostnamectl set-hostname m$i; echo '127.0.1.1 m$i' >> /etc/hosts
d=/etc/systemd/network/10-netplan-eth0.network.d; mkdir -p \$d; printf '[Network]\nAddress=10.77.0.$i/24\n' > \$d/address.conf
networkctl reload; networkctl reconfigure eth0
mkdir -p /root/from /root/old /etc/kermanich
printf 'plainHttpRegistries: [\"127.0.0.1:5555\"]\naddress: 10.77.0.$i\n' > /etc/kermanich/node.yaml" || exit 1
    # Through the shell, so that no folder has to be mounted in the machines.
    (cd "$OUT" && tar -c $(ls -d kermanich* kerm-e2e acme-sim aws.types 2>/dev/null)) | on $i 'tar -x --no-same-owner -C /root/from' || exit 1
    (cd "$OLD" && tar -c kermanich* dist) | on $i 'tar -x --no-same-owner -C /root/old' || exit 1
    on $i "set -e
mv /root/from/kerm-e2e /usr/local/bin/; [ ! -e /root/from/acme-sim ] || mv /root/from/acme-sim /usr/local/bin/
printf '[Service]\nExecStart=/usr/local/bin/kerm-e2e registry\nRestart=always\n[Install]\nWantedBy=multi-user.target\n' > /etc/systemd/system/test-registry.service
systemctl daemon-reload; systemctl enable --now test-registry 2>/dev/null
command -v git >/dev/null || { apt-get -qq update; apt-get -qqy install git; } >/dev/null 2>&1
/root/from/kermanich upgrade pack /root/from >/dev/null" || exit 1
done
for i in 1 2 3; do
    on $i "set -e; git init -q --bare -b main /srv/files.git; git clone -q /srv/files.git /root/files 2>/dev/null; cd /root/files; git checkout -qB main
git config user.name e2e; git config user.email e2e@example.invalid; mkdir -p targets/dev
printf 'target: 01k9x3m7q2v8r4t6w0y1z5abcf\ninstallation: e2e\nnamespace: /shop\n' > targets/dev/target.yaml" || exit 1
done
on 1 'mkdir -p -m 700 /root/.ssh; ssh-keygen -q -t ed25519 -N "" -f /root/.ssh/id_ed25519'
key=$(on 1 'cat /root/.ssh/id_ed25519.pub')
for i in $ALL; do on $i "mkdir -p -m 700 /root/.ssh; echo '$key' >> /root/.ssh/authorized_keys"; done

# Machines that an earlier test left on would answer in place of ours, and then every step fails for a strange reason.
alone() {
    on $1 "python3 -Ic '
import socket, struct, sys, time
s = socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(0x0806)); s.bind((\"eth0\", 0)); s.settimeout(0.3)
me = s.getsockname()[4]; other = set(); end = time.time() + 2
for n in range(1, 5):
    s.send(b\"\\xff\" * 6 + me + b\"\\x08\\x06\" + struct.pack(\"!HHBBH\", 1, 0x0800, 6, 4, 1) + me + bytes(10) + socket.inet_aton(\"10.77.0.%d\" % n))
while time.time() < end:
    try: f = s.recv(100)
    except socket.timeout: continue
    if f[20:22] == bytes([0, 2]) and f[28:31] == bytes([10, 77, 0]): other.add((f[31], f[22:28].hex(\":\")))
two = sorted(n for n in {n for n, _ in other} if len([1 for m, _ in other if m == n]) + (n == $1) > 1)
print(*[\"10.77.0.%d is also held by another machine\" % n for n in two], sep=chr(10)); sys.exit(bool(two))'"
}
must "nobody else has our addresses" alone 1
must "nor that of the first machine" alone 2
say "== the older version, with pages that people trust by the root of each machine"
if [ -n "${PUBLISHED:-}" ]; then . "$(dirname "$0")/goes-on.sh"; for i in $ALL; do prepare_images $i || exit 1; done; fi
F="--from /root/old --source file:///srv/files.git"
must "setup of the first member" quiet 1 "/root/old/kermanich setup $F --installation e2e --address 10.77.0.1 ${TESTS:+--test}"
for i in 2 3; do
    token=$(on 1 "kermanich member add m$i --json" | json 'd["token"]')
    # The keys go from one test machine to the other and are written nowhere here.
    on 1 'kermanich member kit /root/kit >/dev/null && cat /root/kit && rm /root/kit' | on $i 'umask 077; cat > /root/kit'
    accept m$i & a=$!
    must "setup of member $i" quiet $i "/root/old/kermanich setup $F --address 10.77.0.$i --kit /root/kit --member $token; r=\$?; rm -f /root/kit; [ \$r = 0 ] || journalctl -u openbao --no-pager -o cat | grep -iE 'error|join' | tail -8; [ \$r = 0 ]"
    wait $a
done
token=$(on 1 'kermanich node add m4 --json' | json 'd["token"]')
if [ -n "${PUBLISHED:-}" ]; then
    accept m4 & a=$!
    must "a machine that only runs programs joins" quiet 4 "/root/old/kermanich setup --from /root/old --join $token"
    wait $a
else
    on 4 'apt-get -qq update; apt-get -o DPkg::Lock::Timeout=300 -qqy install crun cryptsetup-bin nftables conntrack iproute2 lvm2 thin-provisioning-tools e2fsprogs wireguard-tools' >/dev/null 2>&1
    on 4 'install -m 755 /root/old/kermanich-node /root/old/kermanich-hold /usr/local/bin/; install -m 644 /root/old/dist/*.service /root/old/dist/*.slice /etc/systemd/system/; systemctl daemon-reload'
    accept m4 & a=$!
    must "a machine that only runs programs joins" quiet 4 "timeout 300 kermanich-node join $token"
    wait $a
    on 4 'systemctl enable --now kermanich-node kermanich-copies 2>/dev/null'
fi
must "four machines" until_ok 120 is "m1=ready m2=ready m3=ready m4=ready" states
must "three votes" until_ok 180 is 3 votes
[ -z "${PUBLISHED:-}" ] || for i in $ALL; do must "the images of the databases are on m$i" prepare_layers $i; done
program() { cat <<'Y'
kind: Service
name: web
spec:
  copies: 3
  ports: [{port: 80, to: http, protocol: http}]
  rollout: {firstCopyFor: 5s, watch: 10s}
  pod:
    containers:
      main:
        image: IMAGE
        args: [serve]
        ports: {http: 8080}
        resources: {cpu: 50m, memory: 32Mi}
        checks: {ready: {http: /ready, every: 1s}}
---
kind: Route
name: web
spec: {hosts: [shop.example.test], to: Service/web}
Y
}
program | publish first || exit 1
must "each machine shows the page with a root of its own" until_ok 300 pages $DATA/edge-ca.pem $ALL
# What a person has installed until today.
# On the disk, because two machines lose their power below.
for i in $ALL; do on $i "cp $DATA/edge-ca.pem /root/before.pem; sync"; done
check "they are four different roots" [ "$(for i in $ALL; do on $i 'sha256sum < /root/before.pem'; done | sort -u | wc -l | tr -d ' ')" = 4 ]
check "everything settles" until_ok 200 settled

leads() { on 1 'kermanich member list --json' | json 'next(m["name"] for m in d if m["leads"])'; }
active() { local i; for i in 1 2 3; do on $i 'curl -q -s --unix-socket /run/openbao/bao.sock http://x/v1/sys/health' | grep -q '"standby":false' && echo m$i; done; }
# accepted: OpenBao takes the login of each courier. Nothing is cut off here, so an upgrade may never stop at that.
accepted() { local i t; for i in 1 2 3; do t=$(on $i 'kermanich doctor' | grep -E ' courier: '); grep -qE '^ok +courier: ' <<< "$t" || { echo "m$i: $t"; return 1; }; done; }
where() { say "      the core leads on $(leads), OpenBao is active on $(active)"; }
apart() {
    local n a l
    for n in 1 2 3 4 5 6; do
        a=$(active) l=$(leads); say "      OpenBao is active on $a, the core leads on $l"
        [ -n "$a" ] && [ -n "$l" ] && [ "$a" != "$l" ] && return 0
        on "${l#m}" 'systemctl restart kermanich-core'; sleep 15
    done; return 1
}
new() { printf -- '---\nkind: Secret\nname: %s\nspec: {source: {generate: {keys: {password: {password: 32}}}}}\n---\nkind: Volume\nname: %s\nspec: {size: 64Mi}\n' "$1" "$1"; }
ready() { [ "$(on 1 "kermanich get $1 --json" | json 'd["ready"] if isinstance(d, dict) else d[0]["ready"]')" = True ]; }
why() { on 1 "kermanich get $1 --json" | json '[c["text"] for c in (d if isinstance(d, dict) else d[0])["conditions"] if c["name"] == "Ready"][0]'; }
# up [<machine that is left out>]: that one gets no `--at`, because the command then says that there is no such machine.
up() {
    local i; printf '%s' "/root/from/kermanich upgrade --yes --ssh 'ssh -o StrictHostKeyChecking=accept-new'"
    for i in 2 3 4; do if [ "m$i" = "${1:-}" ]; then printf ' --without m%s' $i; else printf ' --at m%s=10.77.0.%s' $i $i; fi; done
}
NEW="--from /root/from --unsigned"
# places: what a person does before an upgrade. Each member gets a place for backups.
places() {
    local i
    check "without a place for backups it does not begin" refused 1 "backup setup" "$(up) $NEW"
    check "and nothing was changed by that" is "0" on 1 'ls /usr/local/lib/kermanich/before 2>/dev/null | wc -l'
    # The first backup of the version published on 23 December can end with "(307)" where the core leads and OpenBao is only
    # on standby. The place is set up all the same, and the known faults of that version say: make it again.
    for i in 1 2 3; do must "m$i has a place for backups" quiet $i 'mkdir -p /srv/backup; kermanich backup setup --to /srv/backup --same-disk --key-file /root/recovery-key || { sleep 5; kermanich backup now; }'; done
}

# format.sh stands here as soon as this version writes something that older programs cannot read.
FORMAT="$(dirname "$0")/format.sh"; if [ -e "$FORMAT" ]; then . "$FORMAT"; else FORMAT=; fi
if [ -n "${PUBLISHED:-}" ]; then
    say "== with a secret that hangs, because core and OpenBao lead on two machines"
    uses() { program | sed 's/^        args: \[serve\]/&\n        env: {SESSION_KEY: {from: Secret\/made, key: password}}/'
        printf -- '---\nkind: Secret\nname: made\nspec: {source: {generate: {keys: {password: {password: 32}}}}, access: [{to: Service/web}]}\n---\nkind: Volume\nname: made\nspec: {size: 64Mi}\n'; things; }
    # held: a short sum of each value that programs have, over all machines. One line: they all have the same one.
    held() { local i; for i in $ALL; do on $i 'for f in /run/kermanich-node/copies/*/c/main/config.json; do sed -n "s/.*SESSION_KEY=\([^\"]*\)\".*/\1/p" $f | sha256sum; done' | grep -v '^e3b0c44298fc'; done | cut -c1-12 | sort -u; }
    same() { [ -n "$KEPT" ] && [ "$(held)" = "$KEPT" ]; }
    all_ready() { local o; for o in Secret/made Volume/made Service/web; do ready $o || return 1; done; }
    ids() { on 1 'kermanich get Secret/made --json; kermanich get Volume/made --json' | python3 -Ic 'import re,sys; print(*re.findall(r"\"id\": *\"([^\"]+)\"", sys.stdin.read()))'; }
    # version <new|old>: all three members have these programs
    version() { local i; for i in 1 2 3; do on $i "cmp -s /usr/local/lib/kermanich/kermanich-core /root/$1/kermanich-core" || { echo "m$i has other programs"; return 1; }; done; }
    # An installation for tests has patches. They lie over what the files say, and an upgrade may not take them away.
    patches() { on 1 'kermanich patch list --json' | json '*[p["number"] for t in d["patched"] for p in t["patches"]]'; }
    patched_files() { on 1 'kermanich patch list --json' | json 'len(d["patched"])'; }
    # with <name>: so many copies run with this variable. The program has three.
    with() { for i in $ALL; do on $i "grep -hc '\"$1=yes\"' /run/kermanich-node/copies/*/c/main/config.json 2>/dev/null"; done | awk '{n += $1} END {print n + 0}'; }
    both_are() { [ "$(with PATCHED) $(with SECOND)" = "$1 $2" ]; }
    patch_holds() {
        [ -n "${TESTS:-}" ] || return 0
        local second
        check "$1: the patch from the published version is there" is "$FIRST" patches
        check "$1: all copies run with it" until_ok 120 both_are 3 0
        check "$1: a second one can be made" quiet 1 'kermanich patch Service/web env.SECOND=yes --for 1h'
        check "$1: all copies run with both" until_ok 120 both_are 3 3
        second=$(patches) second=${second#"$FIRST" }
        check "$1: and taken back" quiet 1 "kermanich patch drop $second"
        check "$1: the first one stays" is "$FIRST" patches
        check "$1: all copies run with it alone" until_ok 120 both_are 3 0
    }
    finished() {
        if [ -n "$FORMAT" ]; then format_finishes; return; fi
        must "the upgrade is finished" quiet 1 "$(up) finish"
        check "everything settles" until_ok 300 settled
    }
    at_the_end() {
        must "the core leads on a machine without the production database" elsewhere
        goes_on "after the upgrade is finished" 330
        [ -z "$DATABASE" ] || check "the engine still reaches the production database" until_ok 60 reaches
    }
    must "they lead on two machines" apart
    [ -z "$DATABASE" ] || must "a way for the orders to the production database, which the published version lacks" orders_way open
    uses | publish second
    sleep 60; say "      the older version, a minute later: Secret/made: $(why Secret/made)"
    if no ready Secret/made; then say "PASS  the secret hangs, as people have it"; else say "      it does not hang: the older version is one from after 23 December 2026"; fi
    check "and they led on two machines the whole time" [ "$(active)" != "$(leads)" ]
    if [ -n "${TESTS:-}" ]; then
        patched() { quiet 1 'kermanich patch Service/web env.PATCHED=yes --for 7d' && return 0
            on 1 'kermanich why Service/web; kermanich node list; kermanich logs Service/web 2>&1 | tail -15; kermanich get Service/web --json | tail -60'
            for i in $ALL; do on $i 'journalctl -u kermanich-node --since -3min --no-pager -o cat | grep -v "^$" | cut -c1-200 | tail -12' | sed "s/^/      m$i: /"; done; return 1; }
        must "a patch in the published version" patched
        FIRST=$(patches); must "it has a number" [ -n "$FIRST" ]
        must "all copies run with it" until_ok 120 both_are 3 0
    else
        places
    fi
    things_made; from_here "the published version"
    must "the upgrade" quiet 1 "$(up) $NEW"; where
    must "all three members have it" version from; orders_way closed
    check "OpenBao accepts each courier" until_ok 30 accepted
    check "the secret, the volume and the program become ready by themselves" until_ok 300 all_ready
    check "everything settles" until_ok 300 settled
    one() { [ "$(held | wc -l | tr -d ' ')" = 1 ]; }
    must "the programs have one value" until_ok 120 one
    must "the core leads on a machine without the production database" elsewhere
    must "and moves to another one" elsewhere "$(leads)"
    goes_on "after the upgrade" 330
    [ -z "$DATABASE" ] || check "the engine reaches the production database on another machine" until_ok 60 reaches
    patch_holds "after the upgrade"
    KEPT=$(held) IDS=$(ids); say "      its sum is $KEPT, the objects are $IDS"
    from_here "before the way back"
    say "== the way back"
    must "back to the older version" quiet 1 "$(up) back"; where
    must "all three members have it" version old; must "the way for the orders" orders_way open
    must "the core leads on a machine without the production database" elsewhere
    check "all is ready" until_ok 200 all_ready
    check "the value is the same" same
    goes_on "after the way back" 60
    patch_holds "after the way back"
    say "== all machines lose their power at once, and the upgrade begins as soon as they answer"
    limactl stop -f $(for i in $ALL; do vm $i; done) >/dev/null 2>&1; for i in $ALL; do limactl stop -f "$(vm $i)" >/dev/null 2>&1; done
    start $(for i in $ALL; do vm $i; done) || exit 1
    began=$SECONDS tries=0 through=
    while [ $((SECONDS - began)) -lt 400 ]; do
        tries=$((tries + 1)); quiet 1 "$(up) $NEW" && { through=1; break; }
        # It may say that it cannot begin yet. It may never stop half way.
        version old || { say "FAIL  the upgrade stopped half way"; FAILED=$((FAILED + 1)); break; }
        sleep 3
    done
    say "      try $tries, $((SECONDS - began)) s after the machines were on"; where
    must "the upgrade goes through" [ -n "$through" ]
    must "all three members have it" version from; orders_way closed
    check "OpenBao accepts each courier" until_ok 30 accepted
    check "all is ready" until_ok 300 all_ready
    check "the value is the same, read anew from OpenBao" until_ok 60 same
    check "secret and volume are the same ones" [ "$(ids)" = "$IDS" ]
    check "every program and database is ready again" until_ok 600 things_ready
    data_there "after all machines had no power"
    say "== back once more, so that the upgrade that will be finished begins with programs that run"
    must "back to the older version" quiet 1 "$(up) back"
    must "all three members have it" version old; must "the way for the orders" orders_way open
    check "all is ready" until_ok 300 all_ready
    from_here "before the second upgrade"
    must "the upgrade${FORMAT:+, without m4}" quiet 1 "$(up ${FORMAT:+m4}) $NEW"; where
    must "all three members have it" version from; orders_way closed
    goes_on "after the second upgrade" 60
    if [ -n "$FORMAT" ]; then format_waits; must "m4 too" quiet 1 "$(up) $NEW"; goes_on "after m4 has it too" 30; fi
    must "they lead on two machines again" apart
    patch_holds "before the upgrade is finished"
    from_here "before the upgrade is finished"
    if [ -n "${TESTS:-}" ]; then
        # The files of the target wait until the last patch has ended, so here the end comes before them.
        finished; at_the_end
        patch_holds "after the upgrade is finished"
        check "the first patch can be taken back too" quiet 1 "kermanich patch drop $FIRST"
        check "no copy runs with it" until_ok 120 both_are 0 0; check "none is left" is 0 patched_files
    fi
    { uses; new again; } | publish third
    for o in Secret/again Volume/again; do check "a new one, $o, is ready within a minute" until_ok 60 ready $o; done
    check "and they led on two machines the whole time" [ "$(active)" != "$(leads)" ]
    check "each machine shows its page as before" until_ok 60 pages /root/before.pem $ALL
    [ -n "${TESTS:-}" ] || { finished; at_the_end; }
    end
fi
if [ -n "${STANDBY:-}" ]; then
    say "== only this: the core leads where OpenBao is a standby"
    if [ "$STANDBY" -ge 2 ]; then
        # lead_to <n>: the core leads there. The lead goes to the member with the most data, and else to the one with the
        # highest number, so handing it over alone can go to and fro between two for ever. The third one stands still
        # meanwhile, and counts no more after some seconds.
        lead_to() {
            local n l o
            for n in 1 2 3 4; do
                l=$(on $1 'kermanich member list --json' | json 'next((m["name"][1:] for m in d if m["leads"]), "")'); [ "$l" = "$1" ] && return 0
                [ -n "$l" ] || { sleep 5; continue; }
                o=$((6 - l - $1)); on $o 'systemctl stop kermanich-core'; sleep 10; on $l 'kermanich member hand-over >/dev/null'
                on $o 'systemctl start kermanich-core'; sleep 3
            done; return 1
        }
        a=$(active) a=${a#m} x=$((a % 3 + 1))
        say "      OpenBao is active on m$a. m$x is the one that is cut off, only for OpenBao"
        planted() { program | sed 's/^        args: \[serve\]/&\n        env: {SESSION_KEY: {from: Secret\/planted, key: value}}/'; for n in 1 2 3; do new made$n; done
            printf -- '---\nkind: Secret\nname: planted\nspec: {source: {import: {keys: [value]}}, access: [{to: Service/web}]}\n'; }
        backup() { on $x 'kermanich backup now > /root/said 2>&1; r=$?; tail -3 /root/said; exit $r'; }
        newest() { on $x 'ls /srv/backup/e2e | grep kermbackup | sort | tail -1'; }
        # cut_off <ports>: only these, so the core goes on. 8201 is what OpenBao members say to each other.
        cut_off() {
            for w in "i input saddr" "o output daddr"; do set -- "$1" $w
                printf 'add table inet cut\nadd chain inet cut %s { type filter hook %s priority -300; }\n' $2 $3
                for d in dport sport; do printf 'add rule inet cut %s ip %s 10.77.0.0/24 tcp %s { %s } drop\n' $2 $4 $d "$1"; done
            done | on $x 'nft delete table inet cut 2>/dev/null; nft -f -'
        }
        # one_way: nobody reaches OpenBao on m$x, but it reaches the others, as behind a firewall of its own. Then it lets
        # people log in, and says what it knew before.
        one_way() { on $x 'nft delete table inet cut 2>/dev/null; nft add table inet cut; nft "add chain inet cut i { type filter hook input priority -300; }"; nft add rule inet cut i ip saddr 10.77.0.0/24 tcp dport 8201 drop'; }
        joined() { on $x 'nft delete table inet cut'; sleep 20; }
        # held <n> <file>: a running program there has this value. It is the first one of Secret/planted: a later one
        # would wait until the version before has been watched for 30 minutes.
        held() { on $1 "grep -lqsFf $2 /run/kermanich-node/copies/*/c/main/config.json"; }
        somewhere() { local i; for i in 1 2 3 4; do held $i /root/marker && return 0; done; return 1; }
        # waits_for: why a program has no value yet, on each machine. No value is printed.
        waits_for() {
            local i; on 1 'kermanich why Service/web; kermanich get Service/web; kermanich doctor | grep -E " (courier|OpenBao): "' 2>&1 | cut -c1-300 | sed 's/^/      /'
            for i in 1 2 3 4; do say "      m$i: $(held $i /root/marker && echo "has it" || echo "does not have it")"
                on $i 'journalctl -u kermanich-node -u kermanich-courier --since -8min --no-pager -o cat | grep -iE "secret|courier|openbao|login" | sort | uniq -c | sort -rn | head -6' | cut -c1-260 | sed 's/^/      /'; done
        }
        timer() { on $x 'systemctl start kermanich-backup.service; journalctl -u kermanich-backup -n 4 --no-pager -o cat'; }
        # bring_back <n> <backup> [older]: on an empty machine, with the programs of this version or of the older one
        bring_back() {
            local with=/root/from; [ -z "${3:-}" ] || with=/root/old
            ALL="$ALL $1"; limactl delete -f "$(vm $1)" >/dev/null 2>&1
            limactl --tty=false clone kerm-base "$(vm $1)" --memory 2 --cpus 2 --network lima:user-v2 >/dev/null && start "$(vm $1)" || return 1
            on $1 "hostnamectl set-hostname m$1; echo '127.0.1.1 m$1' >> /etc/hosts; mkdir -p /root/from /etc/kermanich; echo 'plainHttpRegistries: [\"127.0.0.1:5555\"]' > /etc/kermanich/node.yaml"
            (cd "$OUT" && tar -c $(ls -d kermanich* kerm-e2e aws.types 2>/dev/null)) | on $1 'tar -x --no-same-owner -C /root/from; mv /root/from/kerm-e2e /usr/local/bin/; mkdir -p /root/old'
            (cd "$OLD" && tar -c kermanich* dist) | on $1 'tar -x --no-same-owner -C /root/old'
            on $1 "umask 077; tar -C / -xf -" < "$LAST.tar"; on $1 "cd /srv/backup/e2e && for f in *.kermbackup; do [ \$f = $2 ] || rm \$f; done; ls"
            on $1 'umask 077; cat > /root/marker' < "$LAST.marker"
            on $1 'systemd-run --quiet --unit test-registry /usr/local/bin/kerm-e2e registry; command -v git >/dev/null || { apt-get -qq update; apt-get -qqy install git; } >/dev/null 2>&1; /root/from/kermanich upgrade pack /root/from >/dev/null'
            quiet $1 "$with/kermanich setup --from $with --installation e2e --restore /srv/backup < /root/recovery-key" || return 1
            until_ok 60 on $1 "kermanich status | grep -q 'backup release'" || return 1
            # Which secrets are gone stands there only until the work goes on. A machine alone looks within a minute.
            sleep 60; on $1 'kermanich status > /root/held; cat /root/held' | cut -c1-400
            local dead; dead=$(on $1 "kermanich backup release --why gone 2>&1" | sed -n 's/.*--dead \([^ ]*\).*/\1/p' | head -1)
            quiet $1 "kermanich backup release --why 'the machines are off' --dead $dead"
        }
        # keep: all backups of m$x, for the machines that are new later. Then the cluster is off for good.
        keep() { on $1 'tar -C / -cf - srv/backup root/recovery-key' > "$LAST.tar"; on 1 'cat /root/marker' > "$LAST.marker"; chmod 600 "$LAST.tar" "$LAST.marker"; for i in 1 2 3 4; do limactl stop -f "$(vm $i)" >/dev/null 2>&1; done; }
        if [ "$STANDBY" = 3 ]; then
            say "== the ordinary case: the older version alone, everything is connected, OpenBao is active on another member than the core"
            told() { local r=$1; shift; say "      $*: it ended with $r: $(tail -1 "$LAST" | cut -c1-150)"; }
            # all_files: with one more secret and one more encrypted volume each time. wait_then <n> <name> <command>: in one
            # shell on that machine, so that the backup begins at once when both are there.
            all_files() { planted; for i in $NAMES; do new $i; done; }
            wait_then() { on $1 "for i in \$(seq 200); do kermanich get Secret/$2 --json | grep -q '\"ready\": *true' && kermanich get Volume/$2 --json | grep -q '\"ready\": *true' && break; sleep 0.2; done; [ \$i != 200 ] || exit 9; $3"; }
            on $x 'mkdir -p /srv/backup; kermanich backup setup --to /srv/backup --same-disk --key-file /root/recovery-key > /root/said 2>&1; tail -1 /root/said'
            NAMES="" TAKEN=""
            must "the core leads on m$x" lead_to $x
            on 1 'umask 077; head -c 16 /dev/urandom | od -An -tx1 | tr -d " \n" > /root/marker'
            all_files | publish second; on 1 'kermanich secret set Secret/planted --key value < /root/marker >/dev/null'
            for round in 1 2 3; do
                # By hand, at once after both are there.
                NAMES="$NAMES hand$round"; all_files | publish "hand$round"
                wait_then $x hand$round 'kermanich backup now 2>&1' > "$LAST" 2>&1; told $? "round $round, by hand, at once after the secret"
                b=$(newest); say "      $b, OpenBao is active on $(active), the core leads on $(leads)"; case " $TAKEN " in *" $b:"*) ;; *) TAKEN="$TAKEN $b:hand$round" ;; esac
                # By the timer's own command.
                NAMES="$NAMES timer$round"; all_files | publish "timer$round"
                wait_then $x timer$round 'systemctl start kermanich-backup.service; r=$?; journalctl -u kermanich-backup -n 6 --no-pager -o cat | grep -vE "^(Start|Finish|kermanich-backup)"; exit $r' > "$LAST" 2>&1; told $? "round $round, by the timer's command"
                b=$(newest); say "      $b, OpenBao is active on $(active), the core leads on $(leads)"; case " $TAKEN " in *" $b:"*) ;; *) TAKEN="$TAKEN $b:timer$round" ;; esac
                # The lead goes away and comes back. The secret is made just before, and m$x tries all the time from then on:
                # a member that does not lead ends with 0 and names no backup.
                must "the core leads on m$a" lead_to $a
                NAMES="$NAMES moved$round"; all_files | publish "moved$round"; wait_then $a moved$round true; r=$?
                on $x 'for i in $(seq 600); do t=$(date +%T.%N | cut -c1-12); kermanich backup now > /root/tried 2>&1; r=$?; echo "$t ended with $r: $(tail -1 /root/tried | cut -c1-120)"; grep -q "^[^ ]*kermbackup$" /root/tried && break; sleep 0.2; done | uniq -f 1 | tail -12' > "$LAST.tries" & tries=$!
                must "and again on m$x" lead_to $x
                wait $tries; sed 's/^/        /' "$LAST.tries"; tail -1 "$LAST.tries" > "$LAST"; told $r "round $round, as soon as the lead had moved"
                b=$(newest); say "      $b, OpenBao is active on $(active), the core leads on $(leads)"; case " $TAKEN " in *" $b:"*) ;; *) TAKEN="$TAKEN $b:moved$round" ;; esac
            done
            check "nine backups were made" is 9 eval 'echo $TAKEN | wc -w | tr -d " "'
            # What the published page advises, while the firewall of m$x still lets nobody in: the core goes where OpenBao is active.
            one_way; must "the core leads on m$a, and m$x is closed one way" lead_to $a
            NAMES="$NAMES shut"; all_files | publish shut
            wait_then $a shut 'mkdir -p /srv/backup; kermanich backup setup --to /srv/backup --same-disk --key-file /root/recovery-key; kermanich backup now 2>&1' > "$LAST" 2>&1; told $? "with m$x closed one way, by hand on m$a, where OpenBao is active"
            shut=$(on $a 'ls /srv/backup/e2e | grep kermbackup | sort | tail -1'); say "      $shut, OpenBao is active on $(active), the core leads on $(leads)"
            on $a 'tar -C / -cf - srv/backup root/recovery-key' > "$LAST.shut"; chmod 600 "$LAST.shut"
            keep $x; k=5
            for t in $TAKEN; do
                b=${t%%:*} what=${t#*:}; say "== a restore of $b, made right after $what"
                if ! bring_back $k "$b"; then say "FAIL  it comes back"; FAILED=$((FAILED + 1)); continue; fi
                check "$what: every secret that the backup names is there" on $k 'grep -q "every secret that the backup names is there" /root/held'
                on $k 'grep "is not in it\|are not in it" /root/held' | cut -c1-300
                check "$what: the secret is ready" until_ok 100 on $k "kermanich get Secret/$what --json | grep -q '\"ready\": *true'"
                last=$b; limactl stop -f "$(vm $k)" >/dev/null 2>&1; k=$((11 - k))
            done
            say "== the last one once more, all with the programs of the older version"
            must "it comes back" bring_back $k "$last" older
            check "a program has the value" until_ok 300 held $k /root/marker
            check "its page answers" until_ok 200 on $k "curl -q -skf --max-time 5 --resolve $HOST:443:127.0.0.1 https://$HOST/secret | grep -q true"
            for w in hand3 timer3 moved3; do check "Secret/$w is ready" until_ok 100 on $k "kermanich get Secret/$w --json | grep -q '\"ready\": *true'"; done
            limactl stop -f "$(vm $k)" >/dev/null 2>&1; k=$((11 - k)); mv "$LAST.shut" "$LAST.tar"
            say "== a restore of $shut, made where OpenBao is active, with m$x closed one way"
            must "it comes back" bring_back $k "$shut"
            check "shut: every secret that the backup names is there" on $k 'grep -q "every secret that the backup names is there" /root/held'
            on $k 'grep "is not in it\|are not in it" /root/held' | cut -c1-300
            check "Secret/shut is ready" until_ok 100 on $k "kermanich get Secret/shut --json | grep -q '\"ready\": *true'"
            rm -f "$LAST.tar" "$LAST.marker" "$LAST.tries"; end
        fi
        must "the core leads on m$x" lead_to $x
        on $x 'mkdir -p /srv/backup; kermanich backup setup --to /srv/backup --same-disk --key-file /root/recovery-key > /root/said 2>&1; tail -3 /root/said'
        planted | publish second
        for o in Secret/made1 Secret/made2 Secret/made3; do check "$o is ready" until_ok 200 ready $o; done
        check "the older version makes a backup while all are connected" until_ok 60 backup
        first=$(newest); say "      the backup of the older version: $first"
        for ports in 8201 "8200, 8201"; do
            cut_off "$ports"; say "      the older version, cut off at $ports:"; backup; say "      it ended with $?, the newest is $(newest)"; joined
        done
        one_way; must "the core leads on m$a" lead_to $a
        late() { planted; new late; }; late | publish third
        check "Secret/late is ready" until_ok 200 ready Secret/late
        must "the core leads on m$x, whose OpenBao hears nothing new" lead_to $x
        before=$(newest); say "      the older version, closed one way:"; backup; say "      it ended with $?"
        bad=$(newest); [ "$bad" != "$before" ] || bad=
        say "      ${bad:+it made $bad and called it good}"; joined
        # The upgrade may stop at a member whose OpenBao has no contact, so all are connected again.
        must "the upgrade to the repaired version" quiet 1 "/root/from/kermanich upgrade --yes --ssh 'ssh -o StrictHostKeyChecking=accept-new' --at m2=10.77.0.2 --at m3=10.77.0.3 --at m4=10.77.0.4 --from /root/from --unsigned"
        a=$(active) a=${a#m}
        if [ "$a" = "$x" ]; then x=$((a % 3 + 1)); on $x 'mkdir -p /srv/backup; kermanich backup setup --to /srv/backup --same-disk --key-file /root/recovery-key > /root/said 2>&1; tail -3 /root/said'; first=$(newest); fi
        must "the core leads on m$x, and OpenBao is active on m$a" lead_to $x
        say "      the timer's own command, twice"; timer
        second=$(newest); check "a backup of the repaired version: $second" [ "$first" != "$second" ]
        timer | grep -q "nothing has changed" && say "PASS  and only once"
        cut_off "8200, 8201"
        check "without any contact there is no backup" no backup
        check "and the newest is the one from before" [ "$(newest)" = "$second" ]
        check "doctor says so" on $x 'kermanich doctor | grep -i " backup" | grep -vq "^ok"'
        joined; cut_off 8201
        must "the core leads on m$a, where OpenBao is active" lead_to $a
        on 1 'umask 077; head -c 16 /dev/urandom | od -An -tx1 | tr -d " \n" > /root/marker'
        for i in 2 3 4; do on 1 'cat /root/marker' | on $i 'umask 077; cat > /root/marker'; done
        must "a value is stored while m$x is cut off" on 1 'kermanich secret set Secret/planted --key value < /root/marker >/dev/null'
        # The restores below do not depend on this one: the value is in OpenBao.
        check "a program has it, while m$x is cut off" until_ok 400 somewhere; waits_for
        must "the core leads on m$x again, where OpenBao is behind" lead_to $x
        check "OpenBao is active on another member" [ "$(active)" != "m$x" ]
        must "the repaired version makes a backup there" backup
        third=$(newest); check "it is a new one: $third" [ "$third" != "$second" ]
        on $x 'kermanich backup check < /root/recovery-key 2>&1 | head -4'
        joined; check "a program has it, with all connected" until_ok 200 somewhere
        cut=$(dirname "$0")/../members/cut.sh
        [ ! -f "$cut" ] || check "an OpenBao without contact says so (members/cut.sh)" env NAME="$NAME" bash "$cut"
        keep $x
        # The counter-check: a backup from before must not have it, or the next check would say nothing.
        say "== a restore from ${bad:+the bad backup of the older version}${bad:-a backup before the value was stored}"
        must "it comes back" bring_back 5 "${bad:-$second}"
        [ -z "$bad" ] || check "it names the secret that is gone" on 5 "grep -q Secret/late /root/held"
        check "its page answers" until_ok 200 on 5 "curl -q -skf --max-time 5 --resolve $HOST:443:127.0.0.1 https://$HOST/ready >/dev/null"
        check "the value is not there" no held 5 /root/marker
        limactl stop -f "$(vm 5)" >/dev/null 2>&1
        say "== a restore from the backup that was made while cut off"
        must "it comes back" bring_back 6 "$third"
        check "it says that every secret is there" on 6 'grep -q "every secret that the backup names is there" /root/held'
        check "a program has the value" until_ok 300 held 6 /root/marker
        check "its page answers" until_ok 200 on 6 "curl -q -skf --max-time 5 --resolve $HOST:443:127.0.0.1 https://$HOST/secret | grep -q true"
        on 6 'kermanich get Secret 2>&1 | cut -c1-200'
        rm -f "$LAST.tar" "$LAST.marker"; end
    fi
    must "they lead on two machines" apart
    { program; new made; } | publish second
    sleep 120
    for o in Secret/made Volume/made; do say "      the older version, 2 minutes later: $o: $(why $o)"; check "$o hangs" no ready $o; done
    # The backup of the older version in the same state: by hand, and by its timer.
    lead=$(leads); lead=${lead#m}
    on $lead 'mkdir -p /srv/backup; kermanich backup setup --to /srv/backup --same-disk --key-file /root/recovery-key > /root/said 2>&1; tail -3 /root/said'
    backup() { on "$1" 'kermanich backup now > /root/said 2>&1; r=$?; tail -2 /root/said; exit $r'; }
    say "      the backup by hand, on m$lead, which leads:"; backup $lead; say "      it ended with $?"
    on $lead 'systemctl start kermanich-backup.service; systemctl show -p Result --value kermanich-backup.service; journalctl -u kermanich-backup -n 3 --no-pager -o cat; ls -la /srv/backup /srv/backup/*; kermanich doctor | grep -A1 " backup"; kermanich status | tail -4'
    must "they still lead on two machines" apart
    must "the upgrade to the repaired version" quiet 1 "/root/from/kermanich upgrade --yes --ssh 'ssh -o StrictHostKeyChecking=accept-new' --at m2=10.77.0.2 --at m3=10.77.0.3 --at m4=10.77.0.4 --from /root/from --unsigned"
    must "they lead on two machines again" apart
    for o in Secret/made Volume/made; do check "$o is ready now" until_ok 400 ready $o; done
    { program; new made; new again; } | publish third
    for o in Secret/again Volume/again; do check "a new one, $o, is ready within a minute" until_ok 60 ready $o; done
    check "the new volume is encrypted" is "True" on 1 "kermanich get Volume/again --json | python3 -Ic 'import json,sys; d=json.load(sys.stdin); d=d if isinstance(d, dict) else d[0]; print(d[\"status\"][\"encrypted\"])'"
    check "and they led on two machines the whole time" [ "$(active)" != "$(leads)" ]
    check "everything settles" until_ok 200 settled
    end
fi

say "== before the upgrade"
rooted "doctor of the new version says what becomes of the roots" says /root/from/kermanich "one root for all machines"
on 1 "$(up) $NEW --plan" > "$LAST" 2>&1; cat "$LAST"
rooted "so does the plan, before its first step" python3 -Ic 'import sys; t=open(sys.argv[1]).read(); sys.exit(not 0 < t.find("kermanich authority") < t.find("In this order"))' "$LAST"
check "nothing was changed by that" is "0" on 1 'ls /usr/local/lib/kermanich/before 2>/dev/null | wc -l'
limactl stop -f "$(vm 2)" >/dev/null 2>&1
check "with a member off it does not begin, because of the majority" refused 1 "majority" "$(up m2) $NEW"
start "$(vm 2)"
check "the member is back" until_ok 180 is "m1=ready m2=ready m3=ready m4=ready" states
check "everything settles" until_ok 200 settled

places

say "== the upgrade, with one machine off"
limactl stop -f "$(vm 4)" >/dev/null 2>&1
until_ok 120 eval '[[ "$(states)" != *m4=ready* ]]'
for i in 1 2 3; do calls $i; done
where
must "the upgrade without m4" quiet 1 "$(up m4) $NEW"
where; check "OpenBao accepts each courier" until_ok 30 accepted
on 1 'grep -v "^ *waiting" /root/said | tail -25'
check "the three show the page as before" until_ok 60 pages /root/before.pem 1 2 3
rooted "the root for all waits for the end of the upgrade" refused 1 "kermanich upgrade finish" 'kermanich authority'
rooted "doctor says so" says kermanich "kermanich upgrade finish"

say "== the way back"
must "back to the older version" quiet 1 "$(up m4) back"
check "the pages are as before" until_ok 60 pages /root/before.pem 1 2 3
check "and the file for people leads to them" pages $DATA/edge-ca.pem 1 2 3
check "the older core takes orders" until_ok 60 on 1 'kermanich node label m1 test=back'
check "it is the older one" on 1 'cmp /usr/local/bin/kermanich /root/old/kermanich'

say "== forward again, and the machine that was off comes back"
where
must "the upgrade once more" quiet 1 "$(up m4) $NEW"
where; check "OpenBao accepts each courier" until_ok 30 accepted
for i in 1 2 3; do silence $i; done
check "no caller ever saw a certificate that they do not trust" no_warnings 1 2 3
start "$(vm 4)"
check "m4 comes back with its older agent" until_ok 180 is "m1=ready m2=ready m3=ready m4=ready" states
check "and shows its page as before" until_ok 120 pages /root/before.pem 4
check "the upgrade cannot be finished without it" refused 1 "m4" "$(up) finish"
must "the same command brings the new version to it" quiet 1 "$(up) $NEW"
check "its page is as before" until_ok 120 pages /root/before.pem 4
check "everything settles" until_ok 200 settled

must "the upgrade is finished" quiet 1 "$(up) finish"
on 1 "$(up) back" 2>&1 | tail -2
check "after that nothing leads back" on 1 'cmp /usr/local/bin/kermanich /root/from/kermanich'

if [ -z "$PLAIN" ]; then
say "== one root for all machines"
check "it is there, and does not sign" until_ok 600 is "1-" authorities
check "doctor says what is left to do" says kermanich "kermanich authority use 1"
both() { local i; for i in $ALL; do on $i "[ \$(grep -c BEGIN $DATA/edge-ca.pem) = 2 ]" || return 1; done; }
check "the file of each machine has both roots" until_ok 120 both
on 1 'kermanich authority'
on 1 'kermanich authority root 1' > "$LAST"
for i in $ALL; do on $i 'cat > /root/common.pem' < "$LAST"; done
check "nothing has changed yet" pages /root/before.pem $ALL
check "nobody trusts the page by the new root yet" no page 1 /root/common.pem
check "a person says that it may sign" quiet 1 'kermanich authority use 1'
check "one root is enough for all four" until_ok 900 pages /root/common.pem $ALL
# A root that does not count for the name of the page. Nobody could renew the page then, so it goes at once.
check "a second root, for another name only" quiet 1 'kermanich authority new --only elsewhere.test'
check "it signs from now on" quiet 1 'kermanich authority use 2'
check "each machine shows a page of its own again" until_ok 900 pages /root/before.pem $ALL
check "the first root signs again" quiet 1 'kermanich authority use 1'
check "one root is enough for all four again" until_ok 900 pages /root/common.pem $ALL
check "doctor has nothing more to say about it" until_ok 30 is nothing doctor kermanich
fi

[ -z "$PLAIN" ] || end
say "== a certificate from a public authority, which is simulated"
# The name leads to m3, and the core that leads may be on any member.
for i in $ALL; do on $i "printf '10.77.0.1 acme.example.test\n10.77.0.3 $HOST\n' >> /etc/hosts"; done
on 1 'systemd-run --quiet --unit test-acme /usr/local/bin/acme-sim acme.example.test:14000 /root/acme.pem'
check "the authority answers" until_ok 30 on 1 'curl -q -sS --fail --cacert /root/acme.pem https://acme.example.test:14000/directory'
check "the namespace may use the name" quiet 1 'kermanich share zone example.test /shop'
{ program; cat <<Y; } | publish second || exit 1
---
kind: Entry
name: public
spec: {}
---
kind: Config
name: acme-root
spec:
  files:
    root.pem:
      text: |
$(on 1 'cat /root/acme.pem' | sed 's/^/        /')
---
kind: Authority
name: test
spec:
  acme:
    directory: https://acme.example.test:14000/directory
    agreeToTerms: true
    trust: Config/acme-root
---
kind: Domain
name: web
spec:
  dnsName: $HOST
  visibility: public
  to: Entry/public
  certificate: {from: acme, authority: Authority/test}
Y
# The simulated one makes a root for each certificate, and sends it along. So it is taken from what m1 shows.
chain() { on $1 "openssl s_client -connect 10.77.0.$1:443 -servername $HOST -showcerts </dev/null 2>/dev/null"; }
signed() { chain $1 | grep -q 'i:CN *= *simulated authority'; }
check "machine 1 shows a certificate of the authority" until_ok 300 signed 1
chain 1 | python3 -Ic 'import re,sys; print(re.findall("-----BEGIN CERTIFICATE-----.*?-----END CERTIFICATE-----", sys.stdin.read(), re.S)[-1])' > "$LAST"
for i in $ALL; do on $i 'cat > /root/public.pem' < "$LAST"; done
check "all four show it, and it fits the name" until_ok 120 pages /root/public.pem $ALL
check "the authority has looked at port 80 through the proxy of m3" on 1 "journalctl -u test-acme --no-pager | grep '$HOST/.well-known/acme-challenge/' | grep -q ' 200 '"
check "plain HTTP leads to the page" on 1 "curl -q -sS -o /dev/null -w '%{http_code}' --max-time 5 --resolve $HOST:80:10.77.0.3 http://$HOST/ | grep -q '^30'"
check "everything settles" until_ok 200 settled
if [ $FAILED -gt 0 ]; then
    on 1 'kermanich why Domain/web -n /shop; kermanich why Route/web -n /shop; journalctl -u test-acme --no-pager | tail -20; tail -20 /root/said' 2>&1 | tail -60
fi
end
