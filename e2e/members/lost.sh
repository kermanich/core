#!/bin/bash
# The worst day: one member is left, and its OpenBao does not have all secrets. Runs on the host of the virtual machines:
#   lost.sh <folder with the Linux programs>
# 1. The port of OpenBao is closed for m2, and then hundreds of secrets are stored. What the list says of m2, that nobody else
#    may go, and that m2 does not go on alone. The way is open again, and it gets everything, as a whole copy.
#    m4 only runs programs. A member that is cut off gets no secret for its own programs either, so whoever still has
#    a lost secret is another machine.
# 2. The same again, and this time nobody comes back: `member alone --without-secrets`. What is lost, what goes on, and
#    how what was lost is set again.
# So that a whole copy is needed after hundreds of records and not after thousands, OpenBao keeps fewer old records here:
# `trailing_logs` and `snapshot_threshold` are 50 (10000 and 8192 in an installation). That is the only thing changed.
# VMs are clones of `kerm-base`, with 2 GiB each. `NAME` is the beginning of their names. KEEP=1 leaves them.
set -uo pipefail
OUT=$1 NAME=${NAME:-kerm-lost} FAILED=0 LAST=$(mktemp) FROM=1 MANY=${MANY:-300}
vm() { echo "$NAME-$1"; }
on() { local i=$1; shift; limactl shell --workdir / "$(vm "$i")" -- sudo bash -c "$*" 2> >(grep --line-buffered -v 'level=' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" > "$LAST" 2>&1; do [ $SECONDS -lt $end ] || { tail -3 "$LAST"; return 1; }; sleep 2; done; }
json() { python3 -Ic "import json,sys; d=json.load(sys.stdin); print($1)"; }
is() { local want=$1; shift; [ "$("$@")" = "$want" ]; }
list() { on $FROM 'kermanich member list'; }
leads() { on $FROM 'kermanich member list --json' | json 'next((m["name"] for m in d if m["leads"]), "")'; }
state() { on $FROM 'kermanich node list --json' | json "next((n['state'] for n in d if n['name']=='$1'), '')"; }
all_well() { [ "$(list | grep -c 'up to date')" = "$1" ]; }
secret() { on $FROM "echo $2 | kermanich secret set Secret/$1 -n /e2e --key word" | grep "has version ${3:-[0-9]*}$"; }
logs() { on $FROM "kermanich logs Service/$1 -n /e2e"; }
says() { logs "$1" | grep -qx "$2"; }
off() { limactl stop -f "$(vm "$1")" >/dev/null 2>&1; }
start() { ${KERM_VM_START:-limactl --tty=false start} "$(vm "$1")" >/dev/null; }
apply() { on 2 'kermanich apply /root/files </dev/null'; }

code() { on "$1" "sed -n 's/.*The code of this machine: \([0-9A-Z-]*\).*/\1/p' /root/setup.log | tail -1"; }
has_code() { [ -n "$(code "$1")" ]; }
setup_ended() { [ "$(on "$1" 'cat /root/setup.end 2>/dev/null')" = 0 ]; }
joins() {
    local i=$1 token
    until_ok 60 on $FROM "kermanich member add m$i --json > /root/token"
    token=$(on $FROM 'cat /root/token; rm /root/token' | json 'd["token"]')
    on $i "rm -f /root/setup.end /root/setup.log; systemd-run --quiet --collect --unit setup-\$RANDOM bash -c '/root/from/kermanich setup --join $token --from /root/from >/root/setup.log 2>&1; echo \$? > /root/setup.end'"
    until_ok 600 has_code $i && until_ok 60 on $FROM "kermanich member accept m$i $(code $i)" && until_ok 400 setup_ended $i || { on $i 'tail -5 /root/setup.log'; return 1; }
}
# service <name> <command> <ref at: path>...
service() {
    local n=$1 c=$2; shift 2
    printf -- '---\nkind: Service\nname: %s\nspec:\n  copies: 1\n  oneVersionOnly: true\n  pod:\n    containers:\n      main:\n        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028\n        user: 1000\n        command: [sh, -c]\n' "$n"
    printf "        args: ['%s; exec sleep 100000']\n        resources: {cpu: 50m, memory: 16Mi}\n  uses:\n" "$c"
    for u in "$@"; do printf '    - {ref: %s, at: %s}\n' "${u%% *}" "${u##* }"; done
}
import() { printf -- '---\nkind: Secret\nname: %s\nspec: {source: {import: {keys: [word]}}, access: [%s]}\n' "$1" "$2"; }
disk() { printf -- '---\nkind: Volume\nname: %s\nspec: {size: 64Mi}\n' "$1"; }
on_disk() { service "$1" "[ -e /data/word ] || echo $2 > /data/word; echo \"the disk has \$(cat /data/word) in \$(cat /proc/sys/kernel/random/boot_id)\"" "Volume/$2 at: /data"; }
boot() { on 4 'cat /proc/sys/kernel/random/boot_id'; }
opened() { says "$1" "the disk has $2 in $(boot)"; }
file() { on 2 "cat > /root/files/$1.yaml"; }
# m2 reaches no OpenBao, and none reaches it. Nobody is told so, as with a firewall.
closes() { on 2 'nft -f -' <<'N'
table inet apart {
  chain in { type filter hook input priority -10; tcp dport 8201 ip saddr 10.77.0.0/24 ip saddr != 10.77.0.2 drop; }
  chain out { type filter hook output priority -10; tcp dport 8201 ip daddr != 10.77.0.2 ip daddr 10.77.0.0/24 drop; }
}
N
}
opens() { on 2 'nft delete table inet apart'; }
# The lead is where the way is open.
not_m2() { local n; for n in $(seq 12); do [ -n "$(leads)" ] && [ "$(leads)" != m2 ] && return 0; on 2 'kermanich member hand-over' >/dev/null 2>&1; sleep 5; done; return 1; }

for i in 1 2 3 4; do
    limactl delete -f "$(vm $i)" 2>/dev/null
    limactl --tty=false clone kerm-base "$(vm $i)" --memory 2 --cpus 2 --network lima:user-v2 >/dev/null || exit 1
done
${KERM_VM_START:-limactl --tty=false start} $(for i in 1 2 3 4; do vm $i; done) >/dev/null || exit 1
for i in 1 2 3 4; do
    on $i "set -e
hostnamectl set-hostname m$i; echo '127.0.1.1 m$i' >> /etc/hosts
d=/etc/systemd/network/10-netplan-eth0.network.d; mkdir -p \$d; printf '[Network]\nAddress=10.77.0.$i/24\n' > \$d/address.conf
networkctl reload; networkctl reconfigure eth0
mkdir -p /root/from" || exit 1
    (cd "$OUT" && tar -c kermanich*) | on $i 'tar -x --no-same-owner -C /root/from && /root/from/kermanich upgrade pack /root/from >/dev/null' || exit 1
done
check "the first machine is set up" on 1 '/root/from/kermanich setup --from /root/from --installation e2e --address 10.77.0.1 >/root/setup.log 2>&1 || { tail -5 /root/setup.log; false; }'
for i in 2 3; do check "m$i joins" joins $i; done
FROM=2
check "three members, with all secrets" until_ok 120 all_well 3
token=$(on 1 'kermanich node add m4 --json' | json 'd["token"]')
on 4 "systemd-run --quiet --collect --unit setup-\$RANDOM bash -c '/root/from/kermanich setup --join $token --from /root/from >/root/setup.log 2>&1; echo \$? > /root/setup.end'"
check "m4 joins, and only runs programs" eval 'until_ok 600 has_code 4 && until_ok 60 on 1 "kermanich node accept m4 $(code 4)" && until_ok 400 setup_ended 4 && until_ok 120 is ready state m4'
[ $FAILED = 0 ] || { on 4 'tail -5 /root/setup.log'; exit 1; }
for i in 3 1 2; do
    on $i "sed -i 's/^storage \"raft\" {/&\n  trailing_logs = 50\n  snapshot_threshold = 50\n  snapshot_interval = \"5s\"/' /etc/openbao/openbao.hcl && systemctl restart openbao"
    sleep 5; until_ok 90 all_well 3
done
check "OpenBao keeps fewer old records on all three" until_ok 60 all_well 3
on 2 'mkdir -p /root/files; cat > /root/files/target.yaml' <<'Y'
target: 01kczr4m7n2q9t5v8w3x6y1z0b
installation: e2e
namespace: /e2e
Y
{ import word '{to: Service/user}, {to: Service/later}'; import many '{to: Service/reader}'; disk old; on_disk keeper old; } | file all
for n in m1 m2 m3; do check "$n takes no programs" until_ok 60 on 2 "kermanich node drain $n --why 'they belong on m4'"; done
check "files are applied" until_ok 60 apply
check "a secret from before" until_ok 60 secret word one 1
check "a program writes on its encrypted disk" until_ok 240 opened keeper old

say "== 1. OpenBao of m2 is cut off, and far behind"
check "another one leads" not_m2
until_ok 60 all_well 3
# What is open stays open, so OpenBao does not know yet.
on 2 'nft -f -' <<'N'
table inet apart { chain in { type filter hook input priority -10; ct state new tcp dport 8201 ip saddr 10.77.0.0/24 ip saddr != 10.77.0.2 drop; }; }
N
check "m2 takes no new connections, and the list does not know it" until_ok 20 all_well 3
check "nobody else may go all the same" eval '! on 2 "kermanich member retire m3" > "$LAST" 2>&1 && grep "m2 (OpenBao: no connection to 10.77.0.2:8201)" "$LAST"'
opens; until_ok 60 all_well 3
closes
check "the list says that m2 is cut off, before anything new is stored" until_ok 60 eval 'list | grep "^m2 .*OpenBao: cut off"'
list
check "so nobody else may go" eval '! on 2 "kermanich member retire m3" > "$LAST" 2>&1 && grep "may not have all secrets: m2 (OpenBao: cut off)" "$LAST"'
check "doctor on m2 says it too" eval 'on 2 "kermanich doctor" > "$LAST" 2>&1; grep "^problem.*OpenBao" "$LAST"'
last_record() { on "$1" 'curl -q -s --unix-socket /run/openbao/bao.sock http://openbao/v1/sys/leader' | json 'd.get("raft_applied_index")'; }
at=$(last_record 2)
check "$MANY versions of a secret" on 2 "for n in \$(seq $MANY); do echo many-\$n | kermanich secret set Secret/many -n /e2e --key word >/dev/null || { sleep 2; echo many-\$n | kermanich secret set Secret/many -n /e2e --key word >/dev/null; } || exit 1; done"
sleep 12
say "      the last record: m1 $(last_record 1), m2 $(last_record 2) (it was $at), m3 $(last_record 3)"
check "m2 is hundreds of records behind" [ $(($(last_record 1) - $(last_record 2))) -ge "$MANY" ]
for i in 1 3; do off $i; done
check "m2 does not go on alone, and names what is missing" eval '! on 2 "kermanich member alone --yes" > "$LAST" 2>&1 && grep "nothing was changed.*Secret/many version $MANY" "$LAST"'
opens
start 3
FROM=2
check "with m3 back and the port open, m2 gets everything" until_ok 240 all_well 2
say "      the last record: m2 $(last_record 2), m3 $(last_record 3)"
check "as a whole copy, because the records themselves were gone" on 2 'journalctl -u openbao --since -10min --no-pager -o cat | grep -iE "install.*snapshot|snapshot.*(install|restor)" | tail -3 | cut -c1-250 | grep .'
start 1
check "three again" until_ok 240 all_well 3
list

say "== 2. it is cut off again, and nobody comes back"
check "another one leads" not_m2
until_ok 60 all_well 3
closes
check "it is cut off" until_ok 60 eval 'list | grep "^m2 .*OpenBao: cut off"'
check "a new version that m2 does not get" until_ok 60 secret word two 2
{ printf -- '---\nkind: Secret\nname: made\nspec: {source: {generate: {keys: {word: {password: 20}}}}, access: [{to: Service/user}]}\n'
  service user 'echo "the word is $(cat /word/word), made $(sha256sum < /made/word | cut -c1-12) in $(cat /proc/sys/kernel/random/boot_id)"' 'Secret/word at: /word' 'Secret/made at: /made'
  disk new; } | file more
on_disk writer new | file writer
check "files with a new secret, a new disk and two programs" until_ok 60 apply
check "a program on m4 uses both secrets" until_ok 240 eval 'logs user | grep "the word is two, made "'
used=$(logs user | grep 'the word is two' | tail -1 | sed 's/ in .*//')
check "another one writes on the new encrypted disk" until_ok 240 opened writer new
check "both disks are encrypted" on 4 '[ "$(blkid | grep -c crypto_LUKS)" -ge 2 ]'
copies() { on 4 'pgrep -f "[s]leep 100000" | sort | xargs'; }
running=$(copies)
say "      the programs on m4: $running"
for i in 1 3; do off $i; done
opens
check "m2 does not go on alone" eval '! on 2 "kermanich member alone --yes" > "$LAST" 2>&1 && grep "nothing was changed" "$LAST"'
cat "$LAST"
for w in 'Secret/word version 2' 'Secret/made version 1' 'the key of Volume/new'; do check "it names $w" grep -q "$w" "$LAST"; done
check "and nothing that is there" eval '! grep -qE "Volume/old|Secret/many" "$LAST"'
check "without a reason it does nothing" eval '! on 2 "kermanich member alone --yes --without-secrets \"\"" > "$LAST" 2>&1'; cat "$LAST"
check "it goes on without them" on 2 'kermanich member alone --yes --without-secrets "m1 and m3 burnt" > /root/alone 2>&1'
on 2 'cat /root/alone'
check "the programs have run on all the time" is "$running" copies
check "m2 leads alone" until_ok 30 is m2 leads
dead() {
    local boot; boot=$(on 2 'kermanich node list --json' | json "next(n['boot'] for n in d if n['name']=='$1')")
    [[ $(state "$1") =~ ^(silent|lost)$ ]] && on 2 "kermanich node confirm-dead $1 --boot '$boot' --why 'burnt'"
}
for m in m1 m3; do check "$m is called dead" until_ok 180 dead $m; done
asks() { on 2 'kermanich operations' | grep "$1"; }
check "somebody is asked about the secret" until_ok 400 asks 'Secret/word'
check "and about the one that was made" until_ok 400 asks 'Secret/made'
on 2 'kermanich operations; kermanich status; for o in Secret/word Secret/made Volume/new Service/user Service/writer; do echo "-- $o"; kermanich why $o -n /e2e; done' 2>&1 | cut -c1-400
say "-- a program that starts new"
{ service later 'echo "later has $(cat /word/word)"' 'Secret/word at: /word'; service reader 'echo "reader has $(cat /many/word)"' 'Secret/many at: /many'; } | file later
check "files" until_ok 60 apply
check "one with a secret that is there runs" until_ok 180 says reader "reader has many-$MANY"
sleep 20
check "one with a lost secret does not" eval '! logs later 2>/dev/null | grep -q "later has"'
on 2 'kermanich why Service/later -n /e2e' 2>&1 | cut -c1-500
say "-- m4 starts anew"
was=$(boot)
off 4; start 4
check "it runs" eval '[ -n "$(boot)" ] && [ "$(boot)" != "$was" ]'
check "it is ready" until_ok 240 is ready state m4
check "the disk from before opens" until_ok 240 opened keeper old
check "the disk whose key OpenBao does not have opens too: this machine keeps the key" until_ok 240 opened writer new
check "the program with the lost secrets has them still" until_ok 120 eval 'logs user | grep -qx "$used in $(boot)"'
on 2 'kermanich get Service/user -n /e2e; kermanich get Volume/new -n /e2e; kermanich operations' 2>&1 | cut -c1-300
say "-- what was lost is set again"
check "the secret is stored again" until_ok 60 secret word three 3
check "the program that waited starts" until_ok 240 says later "later has three"
# `oneVersionOnly`: the old copy has ended, and the new one needs both.
check "the one that needs two of them waits for the other" until_ok 60 eval 'on 2 "kermanich why Service/user -n /e2e" | grep "Secret/made version 1 is gone"'
on 2 'kermanich why Service/user -n /e2e' 2>&1 | cut -c1-500
op=$(on 2 'kermanich operations --json' | python3 -Ic 'import json,sys
def walk(x):
    if isinstance(x, dict):
        if "made" in json.dumps(x) and "reissue" in json.dumps(x) and isinstance(x.get("id"), str): return x["id"]
        x = list(x.values())
    if isinstance(x, list):
        for y in x:
            r = walk(y)
            if r: return r
print(walk(json.load(sys.stdin)) or "")')
say "      the question: $op"
check "\`reissue\` makes the other one new" until_ok 60 on 2 "kermanich answer $op reissue"
made_new() { local l; l=$(logs user | tail -1 | sed 's/ in .*//'); [[ "$l" == "the word is three, made "* ]] && [ "${l##* }" != "${used##* }" ]; }
check "and the program gets it" until_ok 240 made_new
say "-- the disk without a key"
{ disk better; service writer 'cp -n /data/word /better/word; echo "both disks have $(cat /data/word) $(cat /better/word)"' 'Volume/new at: /data' 'Volume/better at: /better'; } | file writer
check "its program copies it to a new one" eval 'until_ok 60 apply && until_ok 240 says writer "both disks have new new"'
check "nobody is asked any more" until_ok 400 eval '! on 2 "kermanich operations" | grep -E "Secret/(word|made)"'
check "nor is anybody asked about the disk, which works" eval '! on 2 "kermanich operations" | grep Volume/new'
on 2 'kermanich status; kermanich operations; kermanich get Volume/new -n /e2e' 2>&1 | cut -c1-300
say "failed steps: $FAILED"
[ -n "${KEEP:-}" ] || for i in 1 2 3 4; do limactl delete -f "$(vm $i)" >/dev/null 2>&1; done
exit $((FAILED > 0))
