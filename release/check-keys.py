#!/usr/bin/env python3
"""Usage: check-keys.py <folder with the archives of a release> [<file with keys>]

Looks into every `kermanich` of a release: it has to know exactly the keys of core/release/keys, one main and one spare,
and it has to call itself a release. So no program with a key for tests, and no build of a working copy, gets signed.
It also looks for what is only for tests: a file that belongs in no archive or image, or a program with a simulator in it."""
import importlib.util, io, json, os, re, sys, tarfile

KEY = rb"(?:main|spare) ssh-ed25519 [A-Za-z0-9+/]{68}"
sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("assemble", os.path.join(HERE, "assemble.py"))
assemble = importlib.util.module_from_spec(spec)
spec.loader.exec_module(assemble)

BESIDE = r"release\.txt(\.sig)?|kermanich-0\.\d+\.\d+(-licences\.txt|\.spdx\.json)|kermanich-apt\.gpg|openbao-[\d.]+-source\.tar\.gz|versitygw_v[\d.]+_Linux_(x86_64|arm64)\.tar\.gz"
PAPERS = r"LICENSE|LICENCES\.txt"
OTHERS = r"(openbao|gobgp)_[\d.]+_linux_(amd64|arm64)\.tar\.gz|restic_[\d.]+_linux_(amd64|arm64)"
SERVER = "|".join(map(re.escape, [*assemble.PROGRAMS, *assemble.AWS, "images.tar", "manifest.json"])) + f"|{PAPERS}|{OTHERS}"
# What may run in our images. All but the first two come with the packages of Debian in the one for databases, unchanged.
IN_IMAGES = ["usr/local/bin/kermanich-hello", "usr/local/bin/kermanich-postgres-agent", "usr/bin/pgbackrest", "usr/sbin/update-ca-certificates",
    "usr/share/doc/ca-certificates/examples/ca-certificates-local/debian/rules"]
# A program in Rust names the files that it was made from, for the case that it panics. So a simulator shows also when it
# is in one of our programs, which takes one wrong `features` in a Cargo.toml.
FOR_TESTS = re.compile(rb"crates/(?:sim|conform|trial|test-core)/src/[a-z0-9_/-]+\.rs"
    rb"|crates/[a-z0-9-]+/(?:examples|tests|benches)/[a-z0-9_/-]+\.rs"
    rb"|crates/[a-z0-9-]+/src/(?:[a-z0-9_-]+/)*(?:sim|simulated|tests|cases|sample)(?:/[a-z0-9_/-]+)?\.rs"
    rb"|crates/github/src/provider\.rs"
    rb"|(?<!/)(?:examples|tests|benches)/[a-z0-9_-]+\.rs")


def for_tests(where, b):
    return [f"{where}: has {p.decode()} in it, which is only for tests" for p in sorted(set(FOR_TESTS.findall(b)))]


def in_images(where, b):
    """Every layer of every image. What nobody can read is as bad as what does not belong there."""
    with tarfile.open(fileobj=io.BytesIO(b)) as t:
        for m in t:
            if m.isdir() or m.name in ("index.json", "oci-layout"):
                continue
            body = t.extractfile(m).read() if m.isfile() and re.fullmatch(r"blobs/sha256/[0-9a-f]{64}", m.name) else None
            if body is None:
                yield f"{where}: {m.name} does not belong there"
                continue
            try:
                json.loads(body)
                continue
            except ValueError:
                pass
            try:
                layer = tarfile.open(fileobj=io.BytesIO(body))
            except tarfile.TarError:
                yield f"{where}: nobody can read {m.name}"
                continue
            for x in layer:
                if not x.isfile():
                    continue
                inner = layer.extractfile(x).read()
                library = re.fullmatch(r"usr/lib/[^/]+/lib[^/]+\.so[.\d]*", x.name) and not x.mode & 0o111
                if (x.mode & 0o111 or inner[:4] == b"\x7fELF") and x.name not in IN_IMAGES and not library:
                    yield f"{where}: the program {x.name} belongs in no image"
                yield from for_tests(f"{where}: {x.name}", inner)


folder = sys.argv[1] if len(sys.argv) in (2, 3) else sys.exit(__doc__)
own = sys.argv[2] if len(sys.argv) == 3 else os.path.join(HERE, "keys")
want = set(re.findall(rb"^" + KEY, open(own, "rb").read(), re.M))
if len(want) != 2 or {k.split()[0] for k in want} != {b"main", b"spare"}:
    sys.exit(f"{own} has to have one main and one spare key")
seen, bad = 0, 0
for n in sorted(os.listdir(folder)):
    if not re.fullmatch(r"kermanich-(cli-)?0\.\d+\.\d+-(linux|macos)-[a-z0-9]+\.tar\.gz", n):
        if not re.fullmatch(BESIDE, n):
            print(f"{n}: does not belong in a release")
            bad += 1
        continue
    version = re.search(r"0\.\d+\.\d+", n)[0]
    with tarfile.open(os.path.join(folder, n)) as t:
        b, faults = t.extractfile("kermanich").read(), []
        for m in t:
            if not m.isfile() or not re.fullmatch(f"kermanich|{PAPERS}" if "-cli-" in n else SERVER, m.name):
                faults.append(f"{n}: {m.name} does not belong there")
            elif m.name == "images.tar":
                faults += in_images(f"{n}: images.tar", t.extractfile(m).read())
            elif m.name.startswith("kermanich"):
                faults += for_tests(f"{n}: {m.name}", t.extractfile(m).read())
    for f in faults:
        print(f)
        bad += 1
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
print(f"{seen} programs know the two keys and no other, and nothing in the release is only for tests")
