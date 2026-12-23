#!/bin/bash
# A router with BGP in a network of its own on this machine, on the same wire as eth0. GoBGP speaks, and this script
# gives the kernel the ways that it has learned, over all machines that announce an address.
#   router.sh up <folder with gobgpd and gobgp> <IPv4 address> <IPv6 address> <address of a machine>...
#   router.sh ways <address>    how many machines the kernel sends callers to
#   router.sh speak | silent    the program runs, or not; the kernel keeps its ways meanwhile
#   router.sh trace <trace.py>, untrace    writes down when BFD packets, calls and changes of ways are seen, and prints it
#   router.sh down
# LINK is the card on whose wire the router is.
set -euo pipefail
D=/run/kerm-router LINK=${LINK:-eth0}
in_it() { ip netns exec kerm-router "$@"; }
speak() { systemd-run -q --collect --unit kerm-router-bgp -p NetworkNamespacePath=/run/netns/kerm-router "$(cat $D/programs)/gobgpd" -f $D/gobgpd.toml --log-plain --pprof-disable --metrics-path= --api-hosts=unix://$D/api.sock; }
down() {
    systemctl stop kerm-router-trace kerm-router-bgp kerm-router-ways 2>/dev/null || true
    ip netns del kerm-router 2>/dev/null || true
    rm -rf $D
}
case $1 in
up)
    programs=$2 four=$3 six=$4; shift 4
    down; mkdir -p $D; echo "$programs" > $D/programs; printf '%s\n' "$@" > $D/machines
    ip netns add kerm-router
    ip link add kr0 link "$LINK" type macvlan mode bridge
    ip link set kr0 netns kerm-router
    # Machine and caller are on one wire here. The router must not tell the caller to go there directly.
    in_it sysctl -qw net.ipv4.conf.all.send_redirects=0 net.ipv4.conf.default.send_redirects=0 \
        net.ipv4.conf.kr0.send_redirects=0 net.ipv4.ip_forward=1 net.ipv6.conf.all.forwarding=1 \
        net.ipv4.fib_multipath_hash_policy=1 net.ipv6.fib_multipath_hash_policy=1 \
        net.ipv4.conf.all.rp_filter=0 net.ipv4.conf.kr0.rp_filter=0
    in_it ip link set lo up; in_it ip link set kr0 up
    in_it ip address add "$four/24" dev kr0; in_it ip address add "$six/64" dev kr0 nodad
    {
        printf '[global.config]\n as = 64601\n router-id = "%s"\n' "$four"
        for m in "$@"; do
            case $m in *:*) me=$six kind=ipv6;; *) me=$four kind=ipv4;; esac
            cat <<T
[[neighbors]]
 [neighbors.config]
  neighbor-address = "$m"
  peer-as = 64512
 [neighbors.timers.config]
  hold-time = 9
  keepalive-interval = 3
 [neighbors.transport.config]
  passive-mode = true
  local-address = "$me"
 [neighbors.bfd.config]
  enabled = true
  desired-minimum-tx-interval = 300000
  required-minimum-receive = 300000
  detection-multiplier = 3
 [[neighbors.afi-safis]]
  [neighbors.afi-safis.config]
   afi-safi-name = "$kind-unicast"
T
        done
    } > $D/gobgpd.toml
    cat > $D/ways.py <<'P'
# Ten times a second: what GoBGP knows, given to the kernel. An answer that cannot be read changes nothing.
import json, os, subprocess, sys, time
gobgp, target, card = sys.argv[1:4]
machines, now = open("/run/kerm-router/machines").read().split(), {}
def note(*what):
    try: f = os.open("/run/kerm-router/trace", os.O_WRONLY | os.O_APPEND)
    except OSError: return
    os.write(f, (f"{time.time():.4f} " + " ".join(map(str, what)) + "\n").encode()); os.close(f)
def ip(*a): return subprocess.run(["ip", *a], capture_output=True, text=True)
while True:
    for kind, six in (("ipv4", False), ("ipv6", True)):
        began = time.time()
        try:
            r = subprocess.run([gobgp, "--target=" + target, "-j", "global", "rib", "-a", kind], capture_output=True, text=True, timeout=2)
            rib = json.loads(r.stdout)
            if r.returncode or not isinstance(rib, dict): continue
        except Exception as e: note("slow", kind, "no answer after", round((time.time() - began) * 1000), "ms:", type(e).__name__); continue
        took = round((time.time() - began) * 1000)
        if took > 200: note("slow", kind, "read in", took, "ms")
        want = {}
        for to, paths in rib.items():
            text = json.dumps(paths)
            want[to] = tuple(m for m in machines if (":" in m) == six and f'"{m}"' in text)
        for to in [t for t in now if (":" in t) == six and not want.get(t)]:
            ip("-6" if six else "-4", "route", "del", to); del now[to]
            note("ways", to, "nobody"); print(to, "nobody", flush=True)
        for to, by in want.items():
            if by and now.get(to) != by:
                hops = [x for m in by for x in ("nexthop", "via", m, "dev", card)]
                r = ip("-6" if six else "-4", "route", "replace", to, *hops)
                if r.returncode: print(to, r.stderr.strip(), flush=True)
                else: now[to] = by; note("ways", to, *by); print(to, *by, flush=True)
    time.sleep(0.1)
P
    speak
    systemd-run -q --collect --unit kerm-router-ways -p NetworkNamespacePath=/run/netns/kerm-router python3 -I $D/ways.py "$programs/gobgp" unix://$D/api.sock kr0
    ;;
ways)
    case $2 in *:*) f=-6;; *) f=-4;; esac
    in_it ip $f route show "$2" | grep -o 'via [0-9a-f.:]*' | sort -u | wc -l | tr -d ' ' ;;
speak) speak ;;
silent) systemctl stop kerm-router-bgp ;;
trace)
    : > $D/trace
    systemd-run -q --collect --unit kerm-router-trace -p NetworkNamespacePath=/run/netns/kerm-router -p "StandardOutput=append:$D/trace" python3 -I "$2" kr0 ;;
untrace) systemctl stop kerm-router-trace 2>/dev/null || true; cat $D/trace ;;
down) down ;;
*) echo "what is $1?" >&2; exit 2 ;;
esac
