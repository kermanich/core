# Where the time goes when a machine loses its power. Reads three files: the trace of the router, the journal of its
# GoBGP (short-unix), and the calls (`<when> <answered> <port> <ms> <why>`), which have the clock of another machine.
#   line.py <trace> <journal> <calls> <IPv4 of the machine> <address that is called> <what> [<its addresses> <hops>...]
# <its addresses>: `ip -4 -o addr` on that machine before. <hops>: what `hops.py` wrote on each of the others.
import os, re, statistics, sys
trace, journal, calls, machine, address, what = sys.argv[1:7]
trace = [l.rstrip("\n").split(" ", 2) for l in open(trace, errors="replace") if l.count(" ") >= 2 and l.endswith("\n")]
trace = [(float(t), k, x) for t, k, x in trace]
ports = {int(x): t for t, k, x in trace if k == "call"}
calls = [l.split() for l in open(calls) if l.count(" ") >= 2 and l.endswith("\n")]
said_by_caller = {int(x[2]): f"after {x[3]} ms: {x[4]}" for x in calls if len(x) > 4}
calls = [(float(x[0]), x[1] == "1", int(x[2])) for x in calls]
# The clocks differ by what most calls say. A call takes well under a millisecond to the router.
off = statistics.median([ports[p] - t for t, _, p in calls if p in ports])
bad = sorted(t + off for t, ok, _ in calls if not ok)
bfd = [(t, x.split()) for t, k, x in trace if k == "bfd"]
last = max(t for t, x in bfd if x[0] == machine and x[1] == "up")
said = [(float(l.split()[0]), l) for l in open(journal, errors="replace") if re.match(r"\d+\.\d+ ", l) and machine in l and '"' + machine not in l.replace('"' + machine + '"', machine)]
def first(all): return next((t for t in all if t > last), None)
steps = [
    ("BFD ended the session", first(t for t, l in said if "xpired" in l)),
    ("GoBGP says it is down", first(t for t, l in said if "own" in l and "BFD" not in l)),
    ("the router read that", first(t for t, k, x in trace if k == "ways" and x.startswith(address) and machine not in x)),
    ("the kernel has the way", first(t for t, k, x in trace if k == "kernel" and address in x and machine not in x and "nexthop" in x or k == "kernel" and x.startswith("Deleted " + address))),
]
print(f"{what}: its last BFD packet is 0. It had said that it sends every {[x[2] for t, x in bfd if t == last][0]} ms")
ups = [t for t, x in bfd if x[0] == machine and t <= last]
gaps = [b - a for a, b in zip(ups, ups[1:])]
print(f"  longest time between two of its BFD packets before: {max(gaps, default=0) * 1000:.0f} ms")
for name, t in steps + [("first call that failed", bad[0] if bad else None), ("last call that failed", bad[-1] if bad else None)]:
    print(f"  {'      –' if t is None else f'{(t - last) * 1000:+7.0f}'} ms  {name}")
end = steps[-1][1]
if end: print(f"  {sum(t > end + 0.05 for t in bad):7d} calls failed that began more than 50 ms after the kernel had the way, of {len(bad)}")
odd = [f"{(t - last) * 1000:+.0f} {x}" for t, k, x in trace if k == "slow" and last - 1 < t < last + 5]
odd += [f"{(t - last) * 1000:+.0f} {x}" for t, k, x in trace if k == "kernel" and machine + " dev" in x and "nexthop" not in x and last < t < last + 5]
for x in odd[:12]: print("          ", x)

# ---- where each call that failed after the change had gone ----
if len(sys.argv) > 8 and end:
    # The copies of a machine have addresses from its own /24, and so has the machine.
    nets = {".".join(a.split(".")[:3]) + "." for a in re.findall(r"inet (\d+\.\d+\.\d+\.\d+)", open(sys.argv[7]).read())}
    nets -= {".".join(machine.split(".")[:3]) + ".", ".".join(address.split(".")[:3]) + ".", "127.0.0."}
    gone = lambda copy: any(copy.startswith(n) for n in nets)
    late = {p: t + off for t, ok, p in calls if not ok and t + off > end}
    found, kinds = [], {}
    for f in sys.argv[8:]:
        name = os.path.basename(f).rsplit(".", 1)[-1]
        l = [x.split() for x in open(f) if len(x.split()) == 4 and x.endswith("\n")]
        l = [(float(t), k, int(n), x) for t, k, n, x in l]
        here = [ports[n] - t for t, k, n, _ in l if k == "got" and n in ports]
        if not here: continue
        o = statistics.median(here)
        opened = {(n, x) for _, k, n, x in l if k == "opened"}
        for t, k, n, _ in l:
            if k != "got" or n not in late: continue
            asks = [(a, x) for a, kk, nn, x in l if kk == "asks" and nn == n]
            # The next call comes 50 ms later, so a connection that is opened at once is for this one.
            opens = [(a, x) for a, kk, nn, x in l if kk == "opens" and 0 <= a - t < 0.02 and (nn, x) not in opened]
            if asks and gone(asks[0][1]): kind, (a, x) = "over an open connection to a copy on the dead machine", asks[0]
            elif opens and gone(opens[0][1]): kind, (a, x) = "to a copy on the dead machine that takes no new connection", opens[0]
            elif asks or opens: kind, (a, x) = "to a copy elsewhere", (asks or opens)[0]
            else: kind, (a, x) = "to nobody", (t, "-")
            kinds[kind] = kinds.get(kind, 0) + 1
            found.append(f"  call {n} came to {name} at {(t + o - last) * 1000:+.0f} ms, and {(a - t) * 1000:.1f} ms later its proxy sent it {kind}: {x}. The caller {said_by_caller.get(n, '')}")
    for k, n in sorted(kinds.items()): print(f"  {n:7d} calls that failed after the change went {k}")
    if len(late) > len(found): print(f"  {len(late) - len(found):7d} of them were seen by no other machine")
    for x in found[:6]: print(x)
