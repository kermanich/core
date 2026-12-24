"""Many tests at once that spoil what they get, and look for traces of the one before.

trial.py <how many> <takers> <name>     all of them. The exit code says whether each was well
trial.py one <word> <what>              one test: inside of `kermanich env run`, or with `kermanich env serve`
trial.py busy                           spoils and resets for ever"""
import concurrent.futures as cf
import fcntl, json, os, signal, statistics, subprocess, sys, time, urllib.request

SEED = ("2 seed-2", "seeded")
ME = [sys.executable, "-I", os.path.abspath(__file__)]
OPEN = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def http(at, path, body=None):
    data = body.encode() if body else None
    return OPEN.open(urllib.request.Request(f"http://{at}{path}", data=data), timeout=20).read().decode().strip()


def alone(name):
    """Nobody else may have it now. The kernel takes the lock away also from a test that is killed."""
    os.makedirs("/run/trial", exist_ok=True)
    f = open(f"/run/trial/{name.replace('/', '_')}", "w")
    fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
    return f


def clean(shop, uploads):
    is_ = (http(shop, "/orders"), http(uploads, "/uploads"))
    assert is_ == SEED, f"a trace: {is_}"


def spoil(shop, uploads, word):
    http(shop, "/orders", f"trace-{word}")
    http(uploads, "/uploads", f"trace-{word}")
    is_ = (http(shop, "/orders"), http(uploads, "/uploads"))
    assert is_ == (f"3 trace-{word}", f"trace-{word}"), f"not what was written: {is_}"


class Serve:
    def __init__(self):
        self.p = subprocess.Popen(["kermanich", "env", "serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.n = 0

    def __call__(self, call, **more):
        self.n += 1
        self.p.stdin.write(json.dumps({"id": self.n, "call": call, **more}) + "\n")
        self.p.stdin.flush()
        a = json.loads(self.p.stdout.readline())
        assert a["id"] == self.n and "is" in a, a
        return a["is"]

    def reach(self, env):
        def at(o):
            a = self("address", env=env, object=o)
            return f"{a['host']}:{a['port']}"

        return at("Service/shop"), at("Service/uploads")


def one(word, what):
    if what in ("run", "fails"):
        lock = alone(os.environ["KERMANICH_ENV"])
        at = os.environ["KERMANICH_SERVICE_SHOP"], os.environ["KERMANICH_SERVICE_UPLOADS"]
        clean(*at)
        spoil(*at, word)
        lock.close()
        sys.exit(7 if what == "fails" else 0)
    s = Serve()
    begin = time.time()
    env = s("take", pool="shop", wait="10m")["env"]
    print("took", time.time() - begin, flush=True)
    lock = alone(env)
    clean(*s.reach(env))
    set_ = {"env.TRACE": word}
    if what == "reset":
        s("patch", env=env, object="Service/shop", set=set_)
    spoil(*s.reach(env), word)
    if what == "killed":
        os.kill(os.getpid(), signal.SIGKILL)
    if what == "reset":
        begin = time.time()
        s("reset", env=env)
        print("reset", time.time() - begin, flush=True)
        clean(*s.reach(env))
        spec = subprocess.run(["kermanich", "get", "Service/shop", "-n", env, "--json"], capture_output=True, text=True)
        assert spec.returncode == 0 and word not in spec.stdout, "the patch is still there"
    lock.close()
    s("give", env=env)


def start(n, name):
    what = ("run", "given", "killed", "reset", "fails")[n % 5]
    word = f"{name}-{n}"
    c, want = ME + ["one", word, what], {"killed": -9, "fails": 7}.get(what, 0)
    if what in ("run", "fails"):
        lead = ["--connect", "Service/shop", "--connect", "Service/uploads", "--wait", "10m"]
        c = ["kermanich", "env", "run", "shop", *lead, "--", *c]
    r = subprocess.run(c, capture_output=True, text=True, timeout=3600)
    if r.returncode != want:
        print(f"{word} ({what}): exit {r.returncode}, not {want}\n{r.stdout}{r.stderr}", flush=True)
    times = [l.split() for l in r.stdout.splitlines() if l.startswith(("took ", "reset "))]
    return r.returncode == want, times


def main():
    if sys.argv[1] == "one":
        return one(*sys.argv[2:4])
    if sys.argv[1] == "busy":
        s = Serve()
        env = s("take", pool="shop", wait="10m")["env"]
        n = 0
        while True:
            n += 1
            at = s.reach(env)
            clean(*at)
            spoil(*at, f"busy-{n}")
            s("reset", env=env)
            print("reset done", flush=True)
    many, takers, name = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
    begin = time.time()
    with cf.ThreadPoolExecutor(takers) as pool:
        all_ = list(pool.map(lambda n: start(n, name), range(many)))
    good = sum(ok for ok, _ in all_)
    print(f"      {good} of {many} tests were well, in {time.time() - begin:.0f} s")
    for what in ("took", "reset"):
        t = sorted(float(x) for _, times in all_ for w, x in times if w == what)
        if t:
            print(f"      {what}: middle {statistics.median(t):.1f} s, longest {t[-1]:.1f} s, of {len(t)}")
    sys.exit(good != many)


main()
