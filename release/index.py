#!/usr/bin/env python3
"""Usage: index.py <index.txt> [--add V] [--newest V] [--withdraw V --use W --why TEXT] [--end SHA256:…] [--today D]

Changes the list of releases, or makes a new one. Whoever calls this signs it afterwards. Without an option it only
gets a new date, which it needs every 120 days."""
import argparse, datetime, os, re, sys


def number(v):
    m = re.fullmatch(r"0\.(0|[1-9]\d{0,5})\.(0|[1-9]\d{0,5})", v)
    if not m:
        sys.exit(f"`{v}` is no version, such as 0.3.1")
    return int(m[1]), int(m[2])


a = argparse.ArgumentParser(usage=__doc__)
a.add_argument("file")
for o in ["add", "newest", "withdraw", "use", "why", "end", "today"]:
    a.add_argument("--" + o)
a = a.parse_args()
old = {}
if os.path.exists(a.file):
    lines = open(a.file, encoding="utf-8").read().splitlines()
    if lines[:1] != ["kermanich index 1"]:
        sys.exit(f"{a.file} is no list of releases")
    for l in lines[1:]:
        w, _, r = l.partition(" ")
        old.setdefault(w, []).append(r)
versions, withdrawn, ended = old.get("version", []), old.get("withdrawn", []), old.get("ended", [])
gone = lambda: {w.split(" ")[0] for w in withdrawn}
if a.add:
    number(a.add)
    if a.add in versions:
        sys.exit(f"{a.add} is in the list already. A version is used once")
    versions.append(a.add)
if a.withdraw:
    if not a.use or not a.why:
        sys.exit("--withdraw needs --use <version to take instead> and --why <reason>")
    if a.withdraw not in versions or a.use not in versions:
        sys.exit("both versions have to be in the list")
    if a.withdraw in gone() or a.use in gone() or a.use == a.withdraw:
        sys.exit("one of them was taken back already, or both are the same")
    if any(ord(c) < 32 or ord(c) == 127 for c in a.why):
        sys.exit("the reason is one line of text")
    withdrawn.append(f"{a.withdraw} use {a.use} why {a.why}")
if a.end:
    if not re.fullmatch(r"SHA256:[A-Za-z0-9+/]{43}", a.end):
        sys.exit("--end wants the fingerprint of a key, as `ssh-keygen -l` shows it")
    ended.append(a.end)
good = sorted((v for v in versions if v not in gone()), key=number)
if not good:
    sys.exit("no version would be left")
newest = a.newest or good[-1]
if newest not in good:
    sys.exit(f"{newest} is not in the list, or was taken back")
today = datetime.date.fromisoformat(a.today) if a.today else datetime.datetime.now(datetime.timezone.utc).date()
out = ["kermanich index 1", f"number {int(old.get('number', ['0'])[0]) + 1}", f"made {today}", f"until {today + datetime.timedelta(days=120)}", f"newest {newest}"]
out += [f"version {v}" for v in sorted(versions, key=number)] + [f"withdrawn {w}" for w in withdrawn] + [f"ended {e}" for e in ended]
with open(a.file + ".new", "w", encoding="utf-8") as f:
    f.write("\n".join(out) + "\n")
os.replace(a.file + ".new", a.file)
print("\n".join(out))
