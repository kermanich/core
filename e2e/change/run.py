#!/usr/bin/env python3
"""Changes under load on three VMs of this Mac, and a count of every request that failed.

    KERM_OUT=<folder with the Linux programs, see build.sh> ./run.py up prepare one grow rollouts 10 cut down

Phases: up (clones of the stopped Lima VM `kerm-base`), prepare, one, grow, rollouts <n>, cut (power), failing, once, traces, full (machines without room), programs
(new kermanich programs from KERM_OUT), down. Exit code: number of failed checks."""
import base64, json, os, re, subprocess, sys, time

OUT = os.environ.get("KERM_OUT", "")
HERE = os.path.dirname(os.path.abspath(__file__))
NAME, NET = os.environ.get("KERM_NAME", "kerm-change"), os.environ.get("KERM_NET", "10.78.0")
VMS = [1, 2, 3]
BEGIN, FAILED = time.time(), []


def ip(i):
    return f"{NET}.{i}"


def say(*a):
    print(f"{time.time() - BEGIN:7.1f} ", *a, flush=True)


def check(what, ok, more=""):
    say("PASS " if ok else "FAIL ", what, more)
    if not ok:
        FAILED.append(what)
    return ok


def mac(*a, seconds=600):
    r = subprocess.run(a, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=seconds)
    if r.returncode:
        e = "\n".join(l for l in r.stderr.splitlines() if "level=" not in l)
        raise RuntimeError(f"{a[-1][:80]}: {r.stdout[-1500:]}{e[-1500:]}")
    return r.stdout


def on(i, line, seconds=90):
    return mac("limactl", "shell", "--workdir", "/", f"{NAME}-{i}", "--", "sudo", "bash", "-c", line, seconds=seconds)


def until(seconds, f):
    end = time.time() + seconds
    while True:
        try:
            r = f()
            if r:
                return r
            why = "no"
        except Exception as e:  # noqa: BLE001
            why = str(e)
        if time.time() > end:
            say("waited in vain:", why)
            return None
        time.sleep(0.7)


def k(line, i=1):
    return json.loads(on(i, f"kermanich {line} --json"))


def start(which):
    names = [f"{NAME}-{i}" for i in which]
    tool = os.environ.get("KERM_VM_START")
    if tool:
        mac(tool, *names, seconds=1800)
    else:
        for n in names:
            mac("limactl", "start", "--tty=false", n)


def healthy(nodes, i=1):
    ready = [n["name"] for n in k("node list", i) if n["state"] == "ready"]
    s = k("status", i)
    if len(ready) < nodes or s["settled"] is not True:
        raise RuntimeError(f"ready {ready}, {json.dumps(s)[:600]}")
    return True


# ---- machines and cluster ----


def up():
    for i in VMS:
        mac("limactl", "--tty=false", "clone", "kerm-base", f"{NAME}-{i}", "--memory", "3", "--cpus", "4", "--network", "lima:user-v2")
    start(VMS)


def prepare():
    for i in VMS:
        on(i, f"""set -e
systemctl mask --now apt-daily.timer apt-daily-upgrade.timer 2>/dev/null
hostnamectl set-hostname m{i}; grep -q ' m{i}$' /etc/hosts || echo '127.0.1.1 m{i}' >> /etc/hosts
install -m 755 {OUT}/kerm-e2e {OUT}/kerm-flow /usr/local/bin/
d=/etc/systemd/network/10-netplan-eth0.network.d; mkdir -p $d
printf '[Network]\\nAddress={ip(i)}/24\\n' > $d/address.conf
networkctl reload; networkctl reconfigure eth0
printf '[Service]\\nExecStart=/usr/local/bin/kerm-e2e registry /usr/local/bin/kerm-flow\\nRestart=always\\n[Install]\\nWantedBy=multi-user.target\\n' > /etc/systemd/system/test-registry.service
printf '[Service]\\nEnvironment=CA=/root/ca.crt\\nExecStart=/usr/local/bin/kerm-flow load 127.0.0.1:7777 new={ip(i)}:80/shop.test@20 keep={ip(i)}:80/shop.test@40 post={ip(i)}:80/shop.test@15 grpc={ip(i)}:443/grpc.test@40\\nRestart=always\\n[Install]\\nWantedBy=multi-user.target\\n' > /etc/systemd/system/test-load.service
systemctl daemon-reload; systemctl enable --now test-registry 2>/dev/null
while fuser -s /var/lib/dpkg/lock-frontend; do sleep 1; done
mkdir -p /etc/kermanich /root/from; cp {OUT}/kermanich* /root/from/
printf 'plainHttpRegistries: ["127.0.0.1:5555"]\\naddress: {ip(i)}\\n' > /etc/kermanich/node.yaml
command -v git >/dev/null || {{ apt-get -qq update; apt-get -qqy install git; }} >/dev/null 2>&1
[ -d /srv/shop.git ] || git init -q --bare -b main /srv/shop.git""", 400)
    check("three machines", True)


def publish(which, change=""):
    line = f"""set -e
export GIT_AUTHOR_DATE='2026-12-20T00:00:00Z' GIT_COMMITTER_DATE='2026-12-20T00:00:00Z' GIT_AUTHOR_NAME=e2e GIT_COMMITTER_NAME=e2e GIT_AUTHOR_EMAIL=e@example.invalid GIT_COMMITTER_EMAIL=e@example.invalid
[ -d /root/shop ] || git clone -q /srv/shop.git /root/shop 2>/dev/null
cd /root/shop; git checkout -qB main
[ -e targets ] || {{ cp -r {HERE}/repo/. .; sed -i "s|IMAGE|$(kerm-e2e image /usr/local/bin/kerm-flow)|" targets/dev/*.yaml; git add -A; git commit -qm first; }}
{change}
git add -A; git diff --cached --quiet || git commit -qm change; git push -q origin main; git rev-parse HEAD"""
    ids = {on(i, line).strip() for i in which}
    if len(ids) != 1:
        raise RuntimeError(f"different commits: {ids}")
    on(1, "kermanich sync")


def fresh():
    """The repository as if nobody had pushed yet."""
    on(1, "rm -rf /root/shop /srv/shop.git; git init -q --bare -b main /srv/shop.git")
    publish([1])
    check("everything on one machine", until(200, lambda: healthy(1)))


def one():
    on(1, f"/root/from/kermanich setup --from /root/from --installation e2e --source file:///srv/shop.git --address {ip(1)} 2>&1", 600)
    publish([1])
    check("everything on one machine", until(300, lambda: healthy(1)))


def grow():
    for i in VMS[1:]:
        publish([1, i])
        token = k(f"member add m{i}")["token"]
        kit = on(1, "kermanich member kit /root/kit >/dev/null && base64 -w0 /root/kit && rm /root/kit").strip()
        line = f"umask 077; echo {kit} | base64 -d > /root/kit; /root/from/kermanich setup --from /root/from --source file:///srv/shop.git --address {ip(i)} --kit /root/kit --member {token} 2>&1; r=$?; rm -f /root/kit; exit $r"
        p = subprocess.Popen(["limactl", "shell", "--workdir", "/", f"{NAME}-{i}", "--", "sudo", "bash", "-c", line], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True)
        while p.poll() is None:
            for n in k("node list"):
                if n["name"] == f"m{i}" and n["state"] == "joining" and n.get("fingerprint"):
                    subprocess.run(["limactl", "shell", "--workdir", "/", f"{NAME}-1", "--", "sudo", "kermanich", "node", "accept", f"m{i}", n["fingerprint"]], capture_output=True)
            time.sleep(2)
        check(f"m{i} joined", p.returncode == 0, "" if p.returncode == 0 else p.stdout.read()[-1500:])
    check("three machines ready", until(300, lambda: healthy(3)))


# ---- load ----


def loads(i):
    return on(i, "cp /var/lib/kermanich-node/edge-ca.pem /root/ca.crt; systemctl enable --now test-load 2>/dev/null")


ASK = {"edge": "curl -q -sS -m 10 http://127.0.0.1:7777/{}", "caller": "curl -q -sS -m 10 -H 'Host: caller.test' http://{}/{}"}


def numbers(which, what="numbers"):
    """Counts of all loads: good and bad by kind, and the lines of the failures."""
    good, bad, slow, lines, who = {}, {}, {}, [], {}
    for i in which + ["caller"]:
        if i == "caller":
            t = (until(30, lambda: [on(which[0], ASK["caller"].format(ip(which[0]), what))]) or [""])[0]
        else:
            t = on(i, ASK["edge"].format(what))
        for l in t.splitlines():
            w, _, rest = l.partition(" ")
            if w == "failed":
                lines.append(("m%s" % i if i != "caller" else i) + " " + rest)
                continue
            n, _, name = rest.partition(" ")
            name = ("edge " if i != "caller" else "service ") + name.split("=")[0] if w != "who" else name
            to = {"good": good, "bad": bad, "slowest": slow, "who": who}.get(w)
            if to is None:
                continue
            to[name] = max(to.get(name, 0), int(n)) if w == "slowest" else to.get(name, 0) + int(n)
    return good, bad, slow, lines, who


def report(what, which, allowed=0, least=0):
    good, bad, slow, lines, who = numbers(which)
    for x in sorted(good | bad):
        say(f"    {x:14} {good.get(x, 0):7} good {bad.get(x, 0):5} failed, slowest good answer {slow.get(x, 0)} ms")
    lines.sort(key=lambda l: l.split()[1])
    for l in lines[:12]:
        say("   ", l)
    n, b = sum(good.values()), sum(bad.values())
    check(what, b <= allowed and n >= least, f"{b} of {n + b} requests failed")
    return lines, who


def versions(which):
    _, _, _, _, who = numbers(which, "new")
    time.sleep(1.5)
    _, _, _, _, who = numbers(which)
    return {w.split()[0]: None for w in who}


def set_version(v):
    publish(VMS, f"sed -i 's/VERSION: v[0-9a-z]*/VERSION: {v}/' targets/dev/shop.yaml")


def copies():
    s = k("get Service/shop -n /shop")
    return s[0] if isinstance(s, list) else s


def done(v):
    healthy(3)
    t = on(1, f"for i in $(seq 12); do curl -q -sS -m 3 -H 'Host: shop.test' http://{ip(1)}/who; done | cut -d' ' -f1 | sort -u").split()
    if t != [v]:
        raise RuntimeError(f"{t}")
    return True


def rollouts(n):
    for i in VMS:
        loads(i)
    time.sleep(5)
    numbers(VMS, "new")
    begin = int(time.time() * 1000)
    for x in range(n):
        v = f"v{int(time.time()) % 1000000}"
        s = time.time()
        set_version(v)
        if not check(f"rollout {x + 1} to {v}", until(240, lambda: done(v)), f"{time.time() - s:.0f} s"):
            say(on(1, "kermanich why Service/shop -n /shop 2>&1 | head -30"))
            break
    lines, _ = report(f"{n} rollouts", VMS, least=1000)
    return begin, lines


def where():
    """Machine of the caller, and machines of the shop's copies."""
    t = on(1, f"for i in $(seq 40); do curl -q -sS -m 3 -H 'Host: shop.test' http://{ip(1)}/who; done | cut -d' ' -f2 | sort -u").split()
    for i in VMS:
        if "load" in on(i, "ps axo args | grep '^/shop load' || true"):
            return i, [int(m[1]) for m in t]
    return None, [int(m[1]) for m in t]


def cut():
    for i in VMS:
        loads(i)
    caller, shops = where()
    victims = [i for i in VMS[1:] if i != caller and i in shops]
    if not check("a machine to cut", victims, f"caller on {caller}, shop on {shops}"):
        return
    v = victims[0]
    rest = [i for i in VMS if i != v]
    time.sleep(5)
    numbers(rest, "new")
    time.sleep(5)
    at = int(on(rest[0], "date +%s%3N"))
    mac("limactl", "--tty=false", "stop", "-f", f"{NAME}-{v}")
    say(f"power cut of m{v} begins at {at}")
    time.sleep(60)
    lines, _ = report(f"power cut of m{v}", rest, allowed=10**9)
    if lines:
        t = [int(l.split()[1]) - at for l in lines]
        say(f"    failures ended between {min(t)} and {max(t)} ms after the order to cut")
    start([v])
    check("whole again", until(300, lambda: healthy(3)))


# ---- copies that fail, and spans ----


def running(name="shop"):
    """Node and address of each copy that is ready."""
    t = on(1, f"kermanich get Service/{name} -n /shop").partition("\ncopies:\n")[2]
    rows = [(re.search(r"\bm(\d)\b", l), re.search(r"\b100\.64\.\d+\.\d+\b", l)) for l in t.splitlines() if re.search(r"\bRunning\b", l) and re.search(r"\b(true|yes)\b", l)]
    return sorted((int(n[1]), a[0]) for n, a in rows if n and a)


def ask(copy, path, more=""):
    return on(copy[0], f"curl -q -sS -m 5 {more} http://{copy[1]}:8080{path}").strip()


def measure(what, seconds, allowed):
    numbers(VMS, "new")
    time.sleep(seconds)
    return report(what, VMS, allowed=allowed, least=1000)


def failing():
    """One copy of three goes bad, then all of them."""
    for i in VMS:
        loads(i)
    # After a machine was away, copies move until each has one.
    spread = lambda: (lambda c: c if len({n for n, _ in c}) == 3 == len(c) else None)(running())
    all_ = until(400, spread)
    if not check("three copies on three machines", all_, running()):
        return
    bad = all_[0]
    for how in ["reset", "unavailable"]:
        ask(bad, "/break", f"-d {how}")
        before = int(ask(bad, "/count"))
        # The first answers are the price of finding out: five in a row at each machine, for each kind of port,
        # and the same again after each pause of 10, 20, 30 s.
        lines, _ = measure(f"one copy of three answers with `{how}` for 60 s", 60, 400)
        got = int(ask(bad, "/count")) - before
        check(f"it got few requests while it was bad ({how})", got < 1500, got)
        if how == "reset":
            reads = [l for l in lines if " new=" in l or " keep=" in l]
            check("no request that only reads failed", not reads, f"{len(reads)} {reads[:6]}")
        ask(bad, "/break", "-d ''")
        time.sleep(62)
        before = int(ask(bad, "/count"))
        time.sleep(10)
        check("the copy that works again gets requests", int(ask(bad, "/count")) - before > 200)
    # Everything is broken: second attempts must not multiply what arrives.
    time.sleep(5)
    start_ = [int(ask(c, "/count")) for c in all_]
    time.sleep(10)
    normal = sum(int(ask(c, "/count")) for c in all_) - sum(start_)
    for c in all_:
        ask(c, "/break", "-d reset")
    start_ = [int(ask(c, "/count")) for c in all_]
    time.sleep(10)
    broken = sum(int(ask(c, "/count")) for c in all_) - sum(start_)
    for c in all_:
        ask(c, "/break", "-d ''")
    check("an outage is not multiplied", normal > 1000 and broken < 1.6 * normal, f"{normal} requests in 10 s before, {broken} with all copies broken")


BIG = """kind: Service
name: big
spec:
  copies: 3
  maxDown: 0
  ports:
    - {port: 80, to: http, protocol: http}
  pod:
    containers:
      main:
        image: IMAGE
        args: [serve]
        env: {COPY: {self: name}, NODE: {self: node}, VERSION: w1}
        ports: {http: 8080}
        resources: {cpu: 20m, memory: MEMORYMi}
        checks:
          ready: {http: /ready, port: http, every: 1s}
  rollout: {deadline: 40s, watch: 5s}
---
kind: Route
name: big
spec:
  hosts: [big.test]
  http: serve
  rules:
    - {to: Service/big, port: http}
"""


def full():
    """Each machine has room for one copy of `big` and not for two. Then a new version comes."""
    free = on(1, "kermanich node list; kermanich node list --json")
    size = int(os.environ.get("KERM_BIG", "1100"))
    say(free[:900])
    b = base64.b64encode(BIG.replace("MEMORY", str(size)).encode()).decode()
    publish(VMS, f"echo {b} | base64 -d > targets/dev/big.yaml; sed -i \"s|IMAGE|$(kerm-e2e image /usr/local/bin/kerm-flow)|\" targets/dev/big.yaml")
    check("three large copies", until(200, lambda: len(running("big")) == 3 or None))
    publish(VMS, "sed -i s/w1/w2/ targets/dev/big.yaml")
    why = until(60, lambda: (lambda t: t if "maxDown" in t else None)(on(1, "kermanich why Service/big -n /shop 2>&1")))
    check("without permission it says what is missing and what helps", why and "Closest is" in why, why)
    time.sleep(45)
    say(on(1, "kermanich why Service/big -n /shop 2>&1 | head -12"))
    ask_ = lambda: on(1, f"for i in $(seq 12); do curl -q -sS -m 3 -H 'Host: big.test' http://{ip(1)}/who; done | cut -d' ' -f1 | sort | uniq -c")
    check("the old version serves all the time", "12 w1" in ask_(), ask_())
    load = f"systemd-run -q --unit big-load --collect kerm-flow load 127.0.0.1:7778 new={ip(1)}:80/big.test@50 post={ip(1)}:80/big.test@50"
    on(1, load)
    s = time.time()
    publish(VMS, "sed -i 's/maxDown: 0/maxDown: 1/; s/deadline: 40s/deadline: 2m/; s/w2/w3/' targets/dev/big.yaml")
    fewest = 3

    def new():
        nonlocal fewest
        fewest = min(fewest, len(running("big")))
        return "12 w3" in ask_() and len(running("big")) == 3 or None

    check("with `maxDown: 1` the new version gets in", until(200, new), f"{time.time() - s:.0f} s, never fewer than {fewest} copies seen")
    check("two copies always served", fewest >= 2, fewest)
    t = on(1, "curl -q -sS http://127.0.0.1:7778/numbers; systemctl stop big-load")
    bad = [l for l in t.splitlines() if l.startswith("failed")]
    check("no request failed meanwhile", not bad and "good" in t, t[:600])
    publish(VMS, "rm targets/dev/big.yaml")


def once():
    """No request with an effect ran twice, whatever happened since the copies started."""
    seen = {}
    for c in running():
        for n in ask(c, "/done").split():
            seen[n] = seen.get(n, 0) + 1
    twice = [n for n, x in seen.items() if x > 1]
    check("no request with an effect ran twice", seen and not twice, f"{len(seen)} requests, {len(twice)} twice")


def traces():
    """`traceparent` passes always. Spans go out only once somebody says where, and only the share that is wanted."""
    ids = [f"{0x1000000000000000 + i:016x}{(i * 0x9E3779B97F4A7C15) % 2**64:016x}" for i in range(1, 201)]

    def send(flag="01"):
        for t in range(0, 200, 50):
            on(1, "; ".join(f"curl -q -sS -m 5 -o /dev/null -H 'Host: shop.test' -H 'traceparent: 00-{x}-00f067aa0ba902b7-{flag}' http://{ip(1)}/who" for x in ids[t:t + 50]))

    send()
    got = [ask(c, "/trace") for c in running()]
    # A copy that was set aside just before (see `failing`) may have got nothing.
    got = [g for g in got if g]
    check("traceparent arrives without tracing", len(got) >= 2 and all(any(x in g for x in ids) and "00f067aa0ba902b7" in g for g in got), got)
    caller = running("collector")
    check("a collector", caller)
    for share, low, high in [("100%", 200, 200), ("20%", 15, 70)]:
        publish(VMS, f"printf 'kind: Telemetry\nname: default\nspec:\n  traces: {{sample: {share}%}}\n  alsoSend: [{{to: \"http://{caller[0][1]}:8080\"}}]\n' > targets/dev/telemetry.yaml")
        until(100, lambda: healthy(3))
        time.sleep(8)
        ids = [f"{0x2000000000000000 + int(time.time() * 1000) % 2**40 + i:016x}{(i * 0x9E3779B97F4A7C15) % 2**64:016x}" for i in range(1, 201)]
        numbers(VMS, "new")
        send()
        time.sleep(9)
        n = sum(int(ask(caller[0], "/spans", f"-H 'x-find: {x}'").split()[0]) > 0 for x in ids)
        check(f"spans at {share}", low <= n <= high, f"{n} of 200 traces")
        got = [ask(c, "/trace") for c in running()]
        check("traceparent goes on with the same trace and another parent", all("00f067aa0ba902b7" not in g and len(g) == 55 for g in got), got)
    report("requests while spans are sent", VMS, least=1000)
    publish(VMS, "rm targets/dev/telemetry.yaml")


def programs():
    """The programs from KERM_OUT take the place of the running ones, one machine after another."""
    start(VMS)
    # Files that a run before left, when it ended early, would hold all syncs.
    publish(VMS, "rm -f targets/dev/big.yaml targets/dev/telemetry.yaml")
    check("three machines", until(400, lambda: healthy(3)))
    for i in VMS:
        on(i, f"install -m 755 {OUT}/kerm-e2e {OUT}/kerm-flow /usr/local/bin/; systemctl restart test-registry")
    for i in VMS:
        on(i, f"""set -e; for p in {OUT}/kermanich*; do n=$(basename $p); t=$(command -v $n || find /usr/local /opt/kermanich /usr/lib/kermanich -name $n 2>/dev/null | head -1)
[ -n "$t" ] || continue; cmp -s $p $(readlink -f $t) || {{ cp $p $(readlink -f $t).new; mv $(readlink -f $t).new $(readlink -f $t); }}; done
systemctl restart kermanich-node kermanich-core""")
        check(f"programs on m{i}", until(200, lambda: healthy(3)))
    # What `kermanich upgrade finish` does in the end, without its look at every machine: `Telemetry` waits for it.
    on(1, "kermanich machine raise 2")
    publish(VMS, f'cp {HERE}/repo/targets/dev/*.yaml targets/dev/; sed -i "s|IMAGE|$(kerm-e2e image /usr/local/bin/kerm-flow)|" targets/dev/*.yaml')
    check("the newest test program", until(400, lambda: healthy(3)))


def down():
    for i in VMS:
        subprocess.run(["limactl", "--tty=false", "delete", "-f", f"{NAME}-{i}"], capture_output=True)


def main(a):
    while a:
        p = a.pop(0)
        if p == "rollouts":
            rollouts(int(a.pop(0)))
        else:
            {"up": up, "prepare": prepare, "one": one, "fresh": fresh, "grow": grow, "cut": cut, "failing": failing, "once": once, "full": full,  "traces": traces, "programs": programs, "down": down}[p]()
    say(f"{len(FAILED)} failed")
    return len(FAILED)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
