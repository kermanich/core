#!/usr/bin/env python3
"""Called by schemas.sh: schemas.py <folder with files of Git LFS> <address where their contents are> <new zip>

Each file names the SHA-256 and the size of the real one. What does not fit is refused. The same files give the same zip."""
import concurrent.futures, hashlib, os, re, sys, time, urllib.request, zipfile

NAMED = re.compile(rb"version https://git-lfs\.github\.com/spec/v1\noid sha256:([0-9a-f]{64})\nsize (\d{1,8})\n")


def get(folder, address, name):
    if not re.fullmatch(r"[a-z0-9-]+\.json", name):
        sys.exit(f"{name!r} is no name of a type")
    with open(os.path.join(folder, name), "rb") as f:
        named = NAMED.fullmatch(f.read())
    if not named:
        sys.exit(f"{name} does not name a checksum")
    size = int(named[2])
    for left in (2, 1, 0):
        try:
            with urllib.request.urlopen(f"{address}/{name}", timeout=60) as r:
                body = r.read(size + 1)
            break
        except OSError as e:
            if not left:
                sys.exit(f"{name}: {e}")
            time.sleep(2)
    if len(body) != size or hashlib.sha256(body).hexdigest().encode() != named[1]:
        sys.exit(f"{name} is not the file that the commit names")
    return name, body


def main(folder, address, to):
    names = sorted(os.listdir(folder))
    if not names:
        sys.exit("the commit has no descriptions of types")
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        all = [t.result() for t in [pool.submit(get, folder, address, n) for n in names]]
    # Not compressed, because another zlib packs differently.
    with zipfile.ZipFile(to, "w", zipfile.ZIP_STORED) as z:
        for name, body in all:
            i = zipfile.ZipInfo(name, (1980, 1, 1, 0, 0, 0))
            i.create_system, i.external_attr = 3, 0o644 << 16
            z.writestr(i, body)
    print(f"{len(all)} types, all as the commit names them")


if __name__ == "__main__":
    main(*sys.argv[1:]) if len(sys.argv) == 4 else sys.exit(__doc__)
