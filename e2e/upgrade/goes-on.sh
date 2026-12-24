# shellcheck shell=bash
# Sourced by run.sh with PUBLISHED=1: what the published version has made goes on through the upgrade, the way back and the
# upgrade again. Nothing is started anew that nobody asked for, and no row is lost.
#
#   things               the objects, for the files of the target
#   prepare_images <n>   before the setup of a machine, prepare_layers <n> after it
#   things_made          waits for them, and writes rows and a file
#   from_here            what runs now is what has to go on
#   goes_on <when> <s>   the same copies run, and none of their containers began later. Looks again after <s> seconds:
#                        an engine looks at an object that is settled only every five minutes
#   data_there <when>    every row, and the file on the volume
#   orders_way <word>    open or closed: a way of the test for the orders of the engine to the production database
#
# Databases need the folder DATABASE (README.md): the published engine makes one of the class `production` only with
# KERMANICH_POSTGRES_TEST_IMAGE. Without the folder there are none.
DATABASE=${DATABASE:-} RUNS=$(mktemp) ROWS=500500 ENGINE=/etc/systemd/system/kermanich-engine-postgres.service.d
[ -z "$DATABASE" ] || [ -f "$DATABASE/images.tar" ] || { echo "$DATABASE/images.tar is not there" >&2; exit 2; }

things() {
    cat <<'Y'
---
kind: Entry
name: public
spec: {}
---
kind: StatefulService
name: keeper
spec:
  ports: [{port: 80, to: http, protocol: http}]
  pod:
    containers:
      main:
        image: IMAGE
        args: [serve]
        ports: {http: 8080}
        resources: {cpu: 50m, memory: 32Mi}
        checks: {ready: {http: /ready, every: 1s}}
  volumes:
    data: {size: 64Mi, mount: /data}
Y
    [ -z "$DATABASE" ] || printf -- '---\nkind: Postgres\nname: orders\nspec: {class: dev}\n---\nkind: Postgres\nname: ledger\nspec: {class: production}\n'
}
# The images of the databases come from the folder, and nothing from the internet.
prepare_images() {
    on $1 'printf "volumesPromise: 10\n" >> /etc/kermanich/node.yaml'
    [ -z "$DATABASE" ] || on $1 'cat > /root/old/images.tar' < "$DATABASE/images.tar"
}
prepare_layers() {
    [ -n "$DATABASE" ] || return 0
    local blob plain to
    to=$(on $1 'find /var/lib -type d -name layers -path "*kermanich*" | head -1') && [ -n "$to" ] || return 1
    while read -r blob plain; do
        on $1 "[ -d $to/$plain ] && exit; rm -rf $to/../seed; mkdir -p $to/../seed && /root/old/kermanich-node unpack $to/../seed $plain && mv $to/../seed $to/$plain" < "$DATABASE/blobs/$blob" || return 1
    done < "$DATABASE/layers"
    [ "$1" = 4 ] || on $1 "mkdir -p $ENGINE; printf '[Service]\nEnvironment=KERMANICH_POSTGRES_TEST_IMAGE=$(cat "$DATABASE/image")\n' > $ENGINE/test.conf; systemctl daemon-reload; systemctl restart kermanich-engine-postgres"
}

sql() {
    case $1 in
        orders) on 1 "kermanich exec Service/pg18 -- psql -U postgres -XAtq -v ON_ERROR_STOP=1 -d orders -c '$2'" ;;
        ledger) on 1 "kermanich exec StatefulService/ledger-pg -- psql -h /run/kermanich-postgres/socket -U postgres -XAtq -v ON_ERROR_STOP=1 -d ledger -c '$2'" ;;
    esac
}
# keeper <command with $d>: on the machine that has the volume, with its folder in $d
keeper() {
    local i
    for i in $ALL; do
        on $i "for c in /run/kermanich-node/copies/*; do grep -qs '\"hostname\": *\"keeper-0\"' \$c/c/main/config.json || continue; for d in \$c/volumes/*; do [ -d \$d ] || continue; $1; exit; done; done; exit 9"
        [ $? = 9 ] || return 0
    done; return 1
}
# The published engine cannot give orders to a production database on another machine: port 8099 of the copy answers only
# there. Before the upgrade relays beside the network of kermanich carry them. This version must do without. The way is
# open before the database is made: if its first order fails, the published version never gives another one.
orders_way() {
    local i
    [ -n "$DATABASE" ] || return 0
    for i in $ALL; do on $i 'nft delete table ip test_orders 2>/dev/null; systemctl stop test-orders 2>/dev/null; true'; done
    [ "$1" = open ] || return 0
    for i in $ALL; do
        on $i "cat > /usr/local/bin/test-orders; systemctl reset-failed test-orders 2>/dev/null; systemd-run --quiet --unit test-orders --uid 65534 python3 -I /usr/local/bin/test-orders $(for i in $ALL; do printf '10.77.0.%s ' $i; done)" <<'P' || return 1
import socket, struct, sys, threading, time
def pump(a, b):
    try:
        while d := a.recv(65536): b.sendall(d)
        b.shutdown(socket.SHUT_WR)
    except OSError: pass
def both(a, b):
    a.settimeout(None); b.settimeout(None)
    for x in ((a, b), (b, a)): threading.Thread(target=pump, args=x, daemon=True).start()
def carry(c, copy):
    # From the engine here. The machine that has the copy says so.
    end = time.time() + 10
    while time.time() < end:
        for at in sys.argv[1:]:
            try:
                o = socket.create_connection((at, 18099), 2); o.sendall(copy)
                if o.recv(1) == b"y": return both(c, o)
                o.close()
            except OSError: pass
        time.sleep(1)
    c.close()
def take(c):
    # Where the engine wanted to go. Another machine's relay calls this port itself.
    try: _, port, to = struct.unpack("!HH4s8x", c.getsockopt(socket.SOL_IP, 80, 16))
    except OSError: port = 18099
    if port != 18099: return carry(c, to)
    c.settimeout(2)
    try: o = socket.create_connection((socket.inet_ntoa(c.recv(4)), 8099), 1); c.sendall(b"y")
    except OSError: return c.close()
    both(c, o)
s = socket.create_server(("0.0.0.0", 18099))
while True: threading.Thread(target=take, args=(s.accept()[0],), daemon=True).start()
P
    done
    for i in 1 2 3; do
        on $i "systemctl is-active -q test-orders && nft 'add table ip test_orders; add chain ip test_orders out { type nat hook output priority -150; }; add rule ip test_orders out ip daddr 100.64.0.0/10 tcp dport 8099 meta skuid != 65534 dnat to 10.77.0.$i:18099'" || return 1
    done
}
# ledger_at: the number of the machine that runs the production database
ledger_at() { local i; for i in $ALL; do on $i 'grep -qs "^ledger-pg-0" /run/kermanich-node/copies/*/hostname' && echo $i && return; done; }
# elsewhere [<machine>]: the core leads on a machine without the production database, and not on this one
elsewhere() {
    local n l d; [ -n "$DATABASE" ] || return 0
    d=$(ledger_at); [ -n "$d" ] || { echo "nobody knows where the database is"; return 1; }
    for n in 1 2 3 4 5 6; do
        l=$(leads); say "      the core leads on $l, the production database is on m$d"
        [ -n "$l" ] && [ "$l" != "m$d" ] && [ "$l" != "${1:-}" ] && return 0
        [ -z "$l" ] || on "${l#m}" 'systemctl restart kermanich-core'; sleep 15
    done; return 1
}
# reaches: the engine of the leader talks to the production database on another machine, and without the way of the test
reaches() {
    [ "$(leads)" != "m$(ledger_at)" ] || { echo "the core leads on the machine of the database, so this shows nothing"; return 1; }
    ready Postgres/ledger || { why Postgres/ledger; return 1; }
    ! on "$(leads | tr -d m)" 'nft list table ip test_orders >/dev/null 2>&1'
}
things_ready() {
    local o
    for o in StatefulService/keeper Entry/public ${DATABASE:+Postgres/orders Postgres/ledger}; do ready $o || { echo "$o: $(why $o)"; return 1; }; done
}
things_made() {
    must "a plain service, one with a volume, an entry${DATABASE:+ and two databases} are ready" until_ok 600 things_ready
    # Root of the machine may not write there, only the user of the program.
    must "a file on the volume" keeper 'cd $d && setpriv --reuid $(stat -c %u .) --regid $(stat -c %g .) --clear-groups sh -c "echo kept > kept && sync"'
    for o in ${DATABASE:+orders ledger}; do
        must "$o has a thousand rows" quiet_sql $o 'CREATE TABLE kept AS SELECT generate_series(1, 1000) AS n'
    done
    data_there "at the beginning"
}
quiet_sql() { sql "$@" > "$LAST" 2>&1 || { tail -5 "$LAST"; return 1; }; }
data_there() {
    local o
    for o in ${DATABASE:+orders ledger}; do check "$1: every row of $o is there" is $ROWS sql $o 'SELECT sum(n) FROM kept'; done
    check "$1: the file on the volume is there" is kept keeper 'cat $d/kept'
}

# runs: one line for each container that runs: machine, name of the copy, container, ID of the copy, and when its first
# process began, in ticks since the machine was on. Never what stands in its variables.
runs() {
    local i
    for i in $ALL; do on $i "python3 -Ic '
import glob, json, os
for d in glob.glob(\"/sys/fs/cgroup/kermanich/*/*/\"):
    copy, container = d.rstrip(\"/\").split(\"/\")[-2:]
    try: name = json.load(open(\"/run/kermanich-node/copies/%s/c/%s/config.json\" % (copy, container)))[\"hostname\"]
    except OSError: continue
    began = []
    for at, _, files in os.walk(d):
        try: pids = open(at + \"/cgroup.procs\").read().split()
        except OSError: continue
        for p in pids:
            try: began.append(int(open(\"/proc/%s/stat\" % p).read().rsplit(\")\", 1)[1].split()[19]))
            except OSError: pass
    if began: print(\"m$i\", name, container, copy, min(began))'"; done | sort
}
from_here() {
    check "$1: everything settles" until_ok 300 settled
    runs > "$RUNS"; say "      these go on from here:"; sed 's/^/        /' "$RUNS"
    # An empty list would say yes to everything.
    must "$1: there is something to look at" eval '[ "$(grep -c " web-" "$RUNS")" = 3 ] && grep -q " keeper-0 " "$RUNS" && { [ -z "$DATABASE" ] || grep -q " ledger-pg-0 " "$RUNS"; }'
}
goes_on() {
    sleep "$2"; runs > "$LAST.runs"
    check "$1: the same copies run, and none was started anew" diff "$RUNS" "$LAST.runs"
    rm -f "$LAST.runs"; data_there "$1"
}
