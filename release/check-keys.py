#!/usr/bin/env python3
"""Usage: check-keys.py <folder with the archives of a release> [<file with keys>]

Looks into every `kermanich` of a release: it has to know exactly the keys of core/release/keys, one main and one spare,
and it has to call itself a release. So no program with a key for tests, and no build of a working copy, gets signed."""
import os, re, sys, tarfile

KEY = rb"(?:main|spare) ssh-ed25519 [A-Za-z0-9+/]{68}"
folder = sys.argv[1] if len(sys.argv) in (2, 3) else sys.exit(__doc__)
own = sys.argv[2] if len(sys.argv) == 3 else os.path.join(os.path.dirname(os.path.abspath(__file__)), "keys")
want = set(re.findall(rb"^" + KEY, open(own, "rb").read(), re.M))
if len(want) != 2 or {k.split()[0] for k in want} != {b"main", b"spare"}:
    sys.exit(f"{own} has to have one main and one spare key")
seen, bad = 0, 0
for n in sorted(os.listdir(folder)):
    if not re.fullmatch(r"kermanich-(cli-)?0\.\d+\.\d+-(linux|macos)-[a-z0-9]+\.tar\.gz", n):
        continue
    version = re.search(r"0\.\d+\.\d+", n)[0]
    with tarfile.open(os.path.join(folder, n)) as t:
        b = t.extractfile("kermanich").read()
    has, seen = set(re.findall(KEY, b)), seen + 1
    for k in sorted(has ^ want):
        print(f"{n}: {'knows a key that is not ours' if k in has else 'does not know'}: {k.decode()}")
        bad += 1
    if f"{version}-dev".encode() in b:
        print(f"{n}: is no release, but a build of a working copy")
        bad += 1
if not seen:
    sys.exit(f"{folder} has no programs")
if bad:
    sys.exit("nothing may be signed")
print(f"{seen} programs know the two keys and no other")
