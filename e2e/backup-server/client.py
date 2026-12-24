"""A client that speaks S3 with nothing but the library of Python. It runs on the machine of the backup server.
The logins lie in /root/<name>-<which>, as `backup-server login` writes them."""
import datetime, hashlib, hmac, http.client, json, os, ssl, subprocess, sys, time, urllib.error, urllib.parse, urllib.request
import xml.etree.ElementTree as ET

HOST, DAY = "127.0.0.1:7443", 86400
KEEPER = ["/usr/local/lib/kermanich-backup-server/kermanich", "backup-server"]
CA = "/etc/kermanich-backup-server/authority.pem"


def login(path):
    with open(path) as f:
        d = json.load(f)
    return d["key"], d["secret"]


def root():
    with open("/etc/kermanich-backup-server/root.env") as f:
        d = dict(l.strip().split("=", 1) for l in f)
    return d["ROOT_ACCESS_KEY"], d["ROOT_SECRET_KEY"]


def call(who, method, key="", query=None, body=b"", bucket=None):
    bucket = bucket or ("orders" if who[0] == "root" else who[0].rsplit("-", 1)[0])
    t = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    path = f"/{bucket}" + ("/" + urllib.parse.quote(key) if key else "")
    q = "&".join(sorted(f"{urllib.parse.quote(k, safe='')}={urllib.parse.quote(v, safe='')}" for k, v in (query or {}).items()))
    h = hashlib.sha256(body).hexdigest()
    names = "host;x-amz-content-sha256;x-amz-date"
    text = f"{method}\n{path}\n{q}\nhost:{HOST}\nx-amz-content-sha256:{h}\nx-amz-date:{t}\n\n{names}\n{h}"
    scope = f"{t[:8]}/us-east-1/s3/aws4_request"
    k = ("AWS4" + who[1]).encode()
    for part in (t[:8], "us-east-1", "s3", "aws4_request"):
        k = hmac.new(k, part.encode(), hashlib.sha256).digest()
    sign = hmac.new(k, f"AWS4-HMAC-SHA256\n{t}\n{scope}\n{hashlib.sha256(text.encode()).hexdigest()}".encode(), hashlib.sha256).hexdigest()
    r = urllib.request.Request(f"https://{HOST}{path}" + (f"?{q}" if q else ""), data=body or None, method=method, headers={
        "x-amz-date": t, "x-amz-content-sha256": h,
        "authorization": f"AWS4-HMAC-SHA256 Credential={who[0]}/{scope}, SignedHeaders={names}, Signature={sign}"})
    try:
        with urllib.request.urlopen(r, timeout=20, context=ssl.create_default_context(cafile=CA)) as a:
            return a.status, a.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()
    except (urllib.error.URLError, ConnectionError) as e:
        # It says no and ends the connection while a large file still comes. A small one gets the answer.
        if len(body) < 65536 or not isinstance(getattr(e, "reason", e), (ConnectionResetError, BrokenPipeError)):
            raise
        return call(who, method, key, query, b"x", bucket)


def need(what, good, seen=""):
    print(("ok   " if good else "NOT  ") + what, "" if good else str(seen)[:300])
    if not good:
        sys.exit(1)


def versions(prefix, bucket="orders"):
    """(key, version, mark, latest) of all, the newest first."""
    out, more = [], {}
    while True:
        s, b = call(root(), "GET", query={"versions": "", "prefix": prefix, **more}, bucket=bucket)
        need("list of versions", s == 200, b)
        x = ET.fromstring(b)
        get = lambda e, n: next((c.text for c in e if c.tag.split("}")[-1] == n), None)
        for e in x:
            k = e.tag.split("}")[-1]
            if k in ("Version", "DeleteMarker"):
                out.append((get(e, "Key"), get(e, "VersionId"), k == "DeleteMarker", get(e, "IsLatest") == "true"))
        if get(x, "IsTruncated") != "true":
            return sorted(out, key=lambda v: (v[0], v[3], v[1]), reverse=True)
        more = {"key-marker": get(x, "NextKeyMarker"), "version-id-marker": get(x, "NextVersionIdMarker")}


def rights():
    w, r, other = login("/root/orders-write"), login("/root/orders-read"), login("/root/other-write")
    yes = lambda what, a: need(what, a[0] in (200, 204), a)
    no = lambda what, a: need(what, a[0] == 403, a)
    # A new one each time: this runs before and after an update.
    key = f"data/r/a{time.time_ns()}"
    yes("writes", call(w, "PUT", key, body=b"one"))
    yes("hides", call(w, "DELETE", key))
    v = [x for x in versions(key) if not x[2]]
    need("the version is still there", len(v) == 1, v)
    yes("reads it", call(r, "GET", key, {"versionId": v[0][1]}))
    for who, name in ((w, "the writer"), (r, "the reader")):
        no(f"{name} removes no version", call(who, "DELETE", key, {"versionId": v[0][1]}))
        no(f"{name} changes no rights", call(who, "PUT", query={"policy": ""}, body=b"{}"))
        no(f"{name} does not switch the versions off", call(who, "PUT", query={"versioning": ""}, body=b"<VersioningConfiguration><Status>Suspended</Status></VersioningConfiguration>"))
        no(f"{name} sees nothing of others", call(who, "GET", query={"list-type": "2", "prefix": "data/"}, bucket="other"))
        no(f"{name} writes nothing to others", call(who, "PUT", "data/x", body=b"x", bucket="other"))
        no(f"{name} does not change the status", call(who, "PUT", "server/status", body=b"x"))
        no(f"{name} does not remove the bucket", call(who, "DELETE"))
    yes("another one writes its own", call(other, "PUT", "data/own", body=b"x", bucket="other"))
    no("the reader writes no backup", call(r, "PUT", "data/r/b", body=b"x"))
    no("the writer does not say that a backup is good", call(w, "PUT", "good/data/r", body=b"x"))
    yes("the reader does", call(r, "PUT", "good/data/r", body=b"{}"))
    yes("and takes nothing with it: hides it again as root", call(root(), "DELETE", "good/data/r"))
    no("nor for others", call(r, "PUT", "good/data/r", body=b"x", bucket="other"))
    no("others cannot read it", call(other, "GET", key, {"versionId": v[0][1]}, bucket="orders"))


def begin(who, key):
    """An upload in parts that nobody finishes. No list of files shows it."""
    s, b = call(who, "POST", key, {"uploads": ""})
    need("an upload begins", s == 200, b)
    return next(e.text for e in ET.fromstring(b) if e.tag.endswith("UploadId"))


def begun():
    s, b = call(root(), "GET", query={"uploads": ""})
    need("list of uploads", s == 200, b)
    return b.count(b"<Upload>")


def fill(how, name):
    """A thief who writes until the server says no. Then the others go on."""
    w, r, junk, n, start = login(f"/root/{name}-write"), login(f"/root/{name}-read"), os.urandom(4 << 20), 0, time.time()
    up = begin(w, "data/up") if how == "parts" else None
    while True:
        n += 1
        if how == "parts":
            a = call(w, "PUT", "data/up", {"partNumber": str(n), "uploadId": up}, junk)
        elif how == "tiny":
            a = call(w, "PUT", f"data/t/{n}", body=b"x")
        else:
            a = call(w, "PUT", "data/same", body=junk)
        if a[0] != 200:
            break
        if time.time() - start > (900 if how == "tiny" else 60):
            need("the thief is stopped in time", False, n)
        time.sleep(0.15 if how != "tiny" else 0)
    need("the server says that it is not allowed", a[0] == 403, a)
    print(f"stopped after {n - 1} times and {time.time() - start:.0f} s")
    need("the others write", call(login("/root/orders-write"), "PUT", "data/r/other", body=b"x")[0] == 200)
    need("the reader still reads", call(r, "GET", query={"list-type": "2", "prefix": "data/"})[0] == 200)
    need("and says that a backup is good", call(r, "PUT", "good/data/x", body=b"{}")[0] == 200)
    need("the stopped one hides nothing", call(w, "DELETE", "data/same")[0] == 403)
    # First the right goes, then the status is written.
    for _ in range(20):
        s, b = call(r, "GET", "server/status")
        if b"it holds" in b:
            break
        time.sleep(1)
    need("the status says why", s == 200 and "it holds" in (json.loads(b).get("closed") or ""), b)


def may(name, status):
    a = call(login(f"/root/{name}-write"), "PUT", "data/may", body=b"x" * 5000)
    need(f"{name} gets {status}", str(a[0]) == status, a)


def nospace():
    """The disk has no byte left, and nothing watches it."""
    w, sure, no = login("/root/orders-write"), {}, []
    for n in range(40):
        body = os.urandom(300_000)
        s, b = call(w, "PUT", f"data/full/{n}", body=body)
        if s == 200:
            sure[n] = body
        else:
            no.append((s, b[:200]))
    need("it says no", len(no) > 0, len(sure))
    print(f"{len(sure)} accepted, {len(no)} refused, the first with {no[0]}")
    for n, body in sure.items():
        need(f"file {n} that was accepted is whole", call(w, "GET", f"data/full/{n}")[1] == body)
    seen = {k for k, *_ in versions("data/full/")}
    need("nothing half is in the list", seen == {f"data/full/{n}" for n in sure}, seen)


def lives(name):
    """What a database writes today, and the note of its weekly test."""
    w, r = login(f"/root/{name}-write"), login(f"/root/{name}-read")
    need("it writes", call(w, "PUT", "data/postgres/id1/42/x", body=b"x")[0] == 200)
    note = json.dumps({"at": int(time.time() * 1000), "since": 0, "of": "Postgres/orders"}).encode()
    need("a good check", call(r, "PUT", "good/data/postgres/id1/42", body=note)[0] == 200)


def bucket(name):
    return call(root(), "GET", query={"versioning": ""}, bucket=name)[0] == 200


def many(name, n):
    """n small files, as the log of a database makes one a minute. Half of them hidden, as after some weeks."""
    from concurrent.futures import ThreadPoolExecutor
    w, base = login(f"/root/{name}-write"), "data/postgres/many/42/archive/main/18-1"
    key = lambda i: f"{base}/00000001{i // 65536:08X}/00000001{i // 65536:08X}{i % 65536:08X}-{'a' * 40}.zst"
    need("the first one", call(w, "PUT", key(0), body=b"x" * 3000)[0] == 200)
    first = f"/srv/backups/objects/{name}/{key(0)}"
    marks = {a: os.getxattr(first, a) for a in os.listxattr(first)}
    owner, folders = os.stat(first), set()
    # The others as copies on the disk itself, with the same attributes: through S3 it would take hours.
    for i in range(1, n):
        p = f"/srv/backups/objects/{name}/{key(i)}"
        if (d := os.path.dirname(p)) not in folders:
            os.makedirs(d, exist_ok=True); os.chown(d, owner.st_uid, owner.st_gid); folders.add(d)
        with open(p, "wb") as f:
            f.write(b"x" * 3000)
        for a, v in marks.items():
            os.setxattr(p, a, v)
        os.chown(p, owner.st_uid, owner.st_gid)
    begin = time.time()
    with ThreadPoolExecutor(32) as pool:
        for s, b in pool.map(lambda i: call(w, "DELETE", key(i)), range(n // 2)):
            need("one more hidden", s == 204, b) if s != 204 else None
    print(f"{n // 2} hidden in {time.time() - begin:.0f} s")


def aged(name, days):
    """The clock moves on, this server has looked each day, and the last weekly test was good."""
    subprocess.run("systemctl stop systemd-timesyncd chrony kermanich-backup-clean.timer 2>/dev/null; true", shell=True)
    now, p = time.time(), "/etc/kermanich-backup-server/server.json"
    with open(p) as f:
        d = json.load(f)
    d["runs"] = [int((now + n * DAY) * 1000) for n in range(1, days)]
    with open(p, "w") as f:
        json.dump(d, f)
    clock(now + days * DAY)
    note = json.dumps({"at": int((time.time() - 60) * 1000), "since": int((time.time() - 20 * DAY) * 1000)}).encode()
    need("a good check", call(login(f"/root/{name}-read"), "PUT", "good/data/postgres/many/42", body=note)[0] == 200)


def gone(name):
    need("the login is refused", call(login(f"/root/{name}-write"), "GET", query={"list-type": "2", "prefix": "data/"})[0] in (403, 404))
    need("the bucket is gone", call(root(), "GET", query={"versioning": ""}, bucket=name)[0] == 404)
    need("the others are there", len(versions("data/r/")) > 0)


def ended(old, new):
    need("the old one is refused", call(login(old), "GET", query={"list-type": "2", "prefix": "data/"})[0] == 403)
    need("the new one is not", call(login(new), "GET", query={"list-type": "2", "prefix": "data/"})[0] == 200)


def clock(at):
    """Sets the clock of this machine. The hypervisor does not set it back while this runs."""
    subprocess.run(["date", "-s", f"@{int(at)}"], check=True, stdout=subprocess.DEVNULL)


def clean():
    r = subprocess.run([*KEEPER, "clean"], capture_output=True, text=True)
    need("clean runs", r.returncode == 0, r.stdout + r.stderr)
    return r.stderr + r.stdout


def left():
    return {(k, "mark" if m else call(root(), "GET", k, {"versionId": v})[1].decode()) for k, v, m, _ in versions("data/h/")}


def history():
    """Forty days in a minute: the clock of the machine moves on, and every day has its look at the backups."""
    subprocess.run("systemctl stop systemd-timesyncd chrony kermanich-backup-clean.timer 2>/dev/null; true", shell=True)
    w, r, day0 = login("/root/orders-write"), login("/root/orders-read"), time.time()
    put = lambda k, b: need(f"{k} is written", call(w, "PUT", f"data/h/{k}", body=b)[0] == 200)
    hide = lambda k: need(f"{k} is hidden", call(w, "DELETE", f"data/h/{k}")[0] == 204)
    good = lambda at: need("a good check", call(r, "PUT", "good/data/h", body=json.dumps({"at": int(at * 1000), "since": int((at - 20 * DAY) * 1000)}).encode())[0] == 200)
    for k in ("expired", "lives", "late", "junk", "junk-deleted", "backup.info"):
        put(k, b"first of " + k.encode())
    begin(w, "data/h/never-finished")
    for a in (["goes-later", "--confirm", "goes-later"], ["other", "--path", "postgres/id1", "--confirm", "other/postgres/id1"]):
        subprocess.run([*KEEPER, "remove", *a], check=True)
    o = login("/root/other-write")
    # Two volumes that nobody wants any more. Only for the first one the reader says so.
    volumes = [f"data/volumes/{v}/1/{f}" for v in ("given-up", "silent") for f in ("config", "data/00/1")]
    for k in volumes:
        need(f"{k} is written", call(w, "PUT", k, body=b"x")[0] == 200)
    for d in range(1, 45):
        clock(day0 + d * DAY)
        if d == 5:
            hide("expired"); put("backup.info", b"second"); put("junk", b"junk"); put("junk-deleted", b"junk"); hide("junk-deleted")
            for k in volumes:
                need(f"{k} is hidden", call(w, "DELETE", k)[0] == 204)
            time.sleep(1)
            note = json.dumps({"at": int(time.time() * 1000), "gone": True, "of": "Volume/given-up"}).encode()
            need("the writer cannot say it", call(w, "PUT", "good/data/volumes/silent/1", body=note)[0] == 403)
            need("the last note", call(r, "PUT", "good/data/volumes/given-up/1", body=note)[0] == 200)
        if d == 25:
            hide("late")
        if d % 7 == 0:
            good(time.time() - 60)
        # Somebody marked the folder of a living database.
        if d < 20:
            need("the marked one writes", call(o, "PUT", "data/postgres/id1/42/x", body=b"x")[0] == 200)
        out = clean()
        there = bucket("goes-later")
        # Seven whole days, and it was removed a moment after the first one began.
        need(f"day {d}: what was removed is {'there' if d < 8 else 'gone'}", there == (d < 8))
        living = len(versions("data/postgres/", "other")) > 0
        need(f"day {d}: what still was written yesterday stays", living if d < 20 else (d < 22 or not living), out)
        if d < 35:
            need(f"day {d}: nothing goes yet", len(versions("data/volumes/given-up/")) == (4 if d >= 5 else 2) and len(left()) == 6 + (5 if d >= 5 else 0) + (1 if d >= 25 else 0), left())
    need("the upload that nobody finished is gone", begun() == 0)
    need("a volume that was given up leaves nothing", not versions("data/volumes/given-up/"))
    need("one without a note stays hidden", len(versions("data/volumes/silent/")) == 4)
    print(out)


def goes():
    f = lambda k: f"data/h/{k}"
    want = {(f("expired"), "mark"), (f("lives"), "first of lives"), (f("late"), "mark"), (f("late"), "first of late"),
            (f("junk"), "junk"), (f("junk"), "first of junk"), (f("junk-deleted"), "mark"), (f("junk-deleted"), "junk"),
            (f("junk-deleted"), "first of junk-deleted"), (f("backup.info"), "second")}
    have = left()
    need("the expired one and the old backup.info are gone, all others stay", have - {(f("expired"), "mark")} == want - {(f("expired"), "mark")}, have ^ want)
    out = clean()
    need("two files with another content are counted", "2 files have another content" in out, out)


def again():
    a = left(); clean(); b = left()
    need("only the mark that hid nothing any more may go", a - b <= {("data/h/expired", "mark")} and b <= a, a ^ b)
    subprocess.run("systemctl start systemd-timesyncd 2>/dev/null; hwclock -s 2>/dev/null; true", shell=True)


def status():
    for w in ("orders-write", "orders-read", "other-write"):
        s, b = call(login(f"/root/{w}"), "GET", "server/status")
        need(w, s == 200 and json.loads(b)["version"] == "1.12.0" and json.loads(b)["free"] > 0 and json.loads(b)["used"] > 0, b)


def count():
    """What each reader finds in all versions, and that the oldest can be read."""
    n = 0
    for name in ("orders", "other"):
        r = login(f"/root/{name}-read")
        all_ = [v for v in versions("data/", name) if not v[2]]
        n += len(all_)
        for k, v, *_ in all_[:: max(1, len(all_) // 20)]:
            s, b = call(r, "GET", k, {"versionId": v})
            need(f"{k} can be read", s == 200, b)
    print(f"{n} versions")


def old():
    """A login of before with the authority that came with it."""
    with open("/root/orders-write") as f:
        ca = json.load(f)["ca"]
    with open(CA) as f:
        need("the authority is another one", f.read().strip() != ca.strip())
    print(call(login("/root/orders-write"), "GET", query={"list-type": "2", "prefix": "data/"})[0], "with the new one")
    sys.exit(1)


def content(n):
    return hashlib.sha256(str(n).encode()).digest() * (1 + n * 7919 % 9000)


def write():
    """Writes numbered files without a pause and notes those that were confirmed, on the disk of the same machine
    and with fsync, so the notes survive the cut as well."""
    w = login("/root/orders-write")
    n = int(open("/root/number").read()) if os.path.exists("/root/number") else 0
    with open("/root/confirmed", "a") as f:
        while True:
            n += 1
            try:
                if call(w, "PUT", f"data/c/{n}", body=content(n))[0] == 200:
                    f.write(f"{n}\n"); f.flush(); os.fsync(f.fileno())
                if n % 5 == 0 and n > 5 and call(w, "DELETE", f"data/c/{n - 5}")[0] == 204:
                    f.write(f"-{n - 5}\n"); f.flush(); os.fsync(f.fileno())
            except (OSError, http.client.HTTPException) as e:
                # The server starts anew. What was not confirmed may be there or not.
                print(f"file {n}: {e}", flush=True); time.sleep(0.1)


def confirmed():
    with open("/root/confirmed") as f:
        lines = [int(l) for l in f.read().split("\n") if l.strip("-").isdigit()]
    hidden, r = {-n for n in lines if n < 0}, login("/root/orders-read")
    there = {}
    for k, v, mark, latest in versions("data/c/"):
        there.setdefault(int(k.rsplit("/", 1)[1]), []).append((v, mark, latest))
    done = [n for n in lines if n > 0]
    for n in done:
        of = there.get(n, [])
        if not any(not m for _, m, _ in of):
            need(f"file {n} is there", False, of)
        if n in hidden and not (of[0][1] and of[0][2]):
            need(f"file {n} is still hidden", False, of)
    # The content of those around the cut, and some others.
    for n in done[-40:] + done[:: max(1, len(done) // 40)]:
        v = next(v for v, m, _ in there[n] if not m)
        s, b = call(r, "GET", f"data/c/{n}", {"versionId": v})
        if s != 200 or b != content(n):
            need(f"file {n} has its content", False, (s, len(b)))
    with open("/root/number", "w") as f:
        f.write(str(max(done + list(there) + [0]) + 10)); f.flush(); os.fsync(f.fileno())
    print(f"{len(done)} files, {len(hidden)} of them hidden")


{"rights": rights, "ended": lambda: ended(*sys.argv[2:4]), "history": history, "clean": goes, "again": again, "status": status,
 "write": write, "confirmed": confirmed, "fill": lambda: fill(*sys.argv[2:4]), "may": lambda: may(*sys.argv[2:4]),
 "nospace": nospace, "count": count, "lives": lambda: lives(sys.argv[2]), "many": lambda: many(sys.argv[2], int(sys.argv[3])), "aged": lambda: aged(sys.argv[2], int(sys.argv[3])), "old": old, "gone": lambda: gone(sys.argv[2])}[sys.argv[1]]()
