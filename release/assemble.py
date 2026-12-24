#!/usr/bin/env python3
"""Usage: assemble.py <results of build.sh> <programs of others> <folder with SBOM and licences> <new folder>

Makes the archives of a release and `release.txt`, which names them all. The same files in give the same bytes out,
with the same Python; assemble.sh runs it in the container of the build."""
import datetime, gzip, hashlib, io, os, re, sys, tarfile

PROGRAMS = ["kermanich", "kermanich-core", "kermanich-courier", "kermanich-node", "kermanich-hold", "kermanich-engine-postgres", "kermanich-ui"]
# All of them or none.
AWS = ["kermanich-broker-aws", "kermanich-engine-aws", "aws.types"]
# Not programs: nobody may run them.
PLAIN = ["manifest.json", "aws.types", "images.tar"]
HERE = os.path.dirname(os.path.abspath(__file__))


def stop(text):
    sys.exit("assemble: " + text)


def read(*path):
    with open(os.path.join(*path), "rb") as f:
        return f.read()


def archive(to, when, files):
    """`files`: name -> (bytes, may be run)."""
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.USTAR_FORMAT) as t:
        for name in sorted(files):
            body, run = files[name]
            i = tarfile.TarInfo(name)
            i.size, i.mtime, i.mode = len(body), when, 0o755 if run else 0o644
            t.addfile(i, io.BytesIO(body))
    with open(to, "wb") as f, gzip.GzipFile(filename="", fileobj=f, mode="wb", compresslevel=9, mtime=0) as z:
        z.write(raw.getvalue())


def own(built, kind, image):
    """Whether `images.tar` has this image of ours, undamaged."""
    with tarfile.open(os.path.join(built, kind, "images.tar")) as t:
        name = "blobs/" + image.replace(":", "/")
        b = t.extractfile(name).read() if name in t.getnames() else b""
    if hashlib.sha256(b).hexdigest() != image.split(":")[1]:
        stop(f"{kind}/images.tar is damaged, or lacks {image}")


def names_the_image(built, kinds):
    """`kermanich init` writes the image of `kermanich-hello` by its digest. All programs have to name the one that is in
    the archives, or people would begin with an image that is nowhere. The zeros that stand for "no image yet" are in
    every program too (`NO_IMAGE` in starter.rs), and alone they are not enough."""
    is_ = read(built, "hello").decode().strip()
    for k in kinds:
        said = set(re.findall(rb"ghcr\.io/kermanich/hello@(sha256:[0-9a-f]{64})", read(built, k, "kermanich")))
        said.discard(b"sha256:" + b"0" * 64)
        if said != {is_.encode()}:
            stop(f"{k}/kermanich names the image {sorted(said)}, and not {is_}")
        if k.startswith("server-"):
            own(built, k, is_)


def names_the_database(built, kinds):
    """The same for our image of PostgreSQL. An engine that names one accepts `class: production`. All of them name the
    published image too, for `class: dev`. The layers below ours are not here: machines get them from Docker Hub."""
    ours = {read(built, "postgres").strip()} if os.path.exists(os.path.join(built, "postgres")) else set()
    for k in (k for k in kinds if k.startswith("server-")):
        said = set(re.findall(rb"docker\.io/library/postgres@(sha256:[0-9a-f]{64})", read(built, k, "kermanich-engine-postgres")))
        if len(said - ours) != 1 or not ours <= said:
            stop(f"{k}/kermanich-engine-postgres names the images {sorted(said)}. One is for `class: dev`, and ours is {sorted(ours)}")
        for image in ours if k.endswith("-amd64") else ():
            own(built, k, image.decode())


def proxy_of(built, kinds):
    """The image of the proxy that the agents ask for. We do not give it out, and `kermanich release get` fetches it by
    this name, so the signed list has to say it. Taken from the programs, so that the two cannot differ."""
    said = set()
    for k in kinds:
        if k.startswith("server-"):
            said.add(frozenset(re.findall(rb"docker\.io/envoyproxy/envoy@sha256:[0-9a-f]{64}", read(built, k, "kermanich-node"))))
    if len(said) != 1 or len(names := next(iter(said))) != 1:
        stop(f"the agents name these images of the proxy, and not one: {sorted(map(sorted, said))}")
    return next(iter(names)).decode()


def main(built, others, papers, out):
    os.mkdir(out)
    version, day = read(built, "version").decode().strip(), read(built, "day").decode().strip()
    when = int(datetime.datetime.fromisoformat(day + "T00:00:00+00:00").timestamp())
    tools = dict(re.findall(r"^([A-Z]+)=(.*)$", read(HERE, "toolchain").decode(), re.M))
    papers_in = {n: (read(p), False) for n, p in [("LICENSE", os.path.join(HERE, "../LICENSE")),
        ("LICENCES.txt", os.path.join(papers, f"kermanich-{version}-licences.txt"))]}
    kinds = sorted(d for d in os.listdir(built) if re.match(r"^(server|cli)-", d))
    compilers = {read(built, n).decode().strip() for n in os.listdir(built) if n.startswith("compiler-")}
    if len(compilers) != 1:
        stop(f"built with several compilers, or with none: {sorted(compilers)}")
    names_the_image(built, kinds)
    names_the_database(built, kinds)
    for k in kinds:
        what, system = k.split("-", 1)
        there = sorted(os.listdir(os.path.join(built, k)))
        aws = AWS if set(AWS) & set(there) else []
        names = PROGRAMS + aws + ["images.tar", "manifest.json"] if what == "server" else ["kermanich"]
        if there != sorted(names):
            stop(f"{k} has {there}, and not {sorted(names)}")
        files = {n: (read(built, k, n), n not in PLAIN) for n in names} | papers_in
        if what == "server":
            cpu = system.split("-")[1]
            for n in [f"openbao_{tools['OPENBAO']}_linux_{cpu}.tar.gz", f"gobgp_{tools['GOBGP']}_linux_{cpu}.tar.gz"]:
                files[n] = (read(others, n), False)
            n = f"restic_{tools['RESTIC']}_linux_{cpu}"
            files[n] = (read(others, n), True)
        name = {"server": "kermanich", "cli": "kermanich-cli"}[what]
        archive(os.path.join(out, f"{name}-{version}-{system}.tar.gz"), when, files)
    for n in [f"kermanich-{version}-licences.txt", f"kermanich-{version}.spdx.json"]:
        open(os.path.join(out, n), "wb").write(read(papers, n))
    # Beside the programs and not in their archive: the source for whoever wants it, and the S3 server for the few machines
    # that are a backup server.
    s3 = [f"versitygw_v{tools['VERSITYGW']}_Linux_{cpu}.tar.gz" for cpu in ("x86_64", "arm64")]
    for n in [f"openbao-{tools['OPENBAO']}-source.tar.gz", *s3]:
        open(os.path.join(out, n), "wb").write(read(others, n))
    if os.path.exists(os.path.join(HERE, "apt.gpg")):
        open(os.path.join(out, "kermanich-apt.gpg"), "wb").write(read(HERE, "apt.gpg"))
    t = f"kermanich release 1\nversion {version}\nmade {day}\ncompiler {compilers.pop()}\n"
    t += "".join(sorted(l + "\n" for l in read(built, "commits").decode().splitlines()))
    t += f"proxy {proxy_of(built, kinds)}\n"
    for n in sorted(os.listdir(out)):
        b = read(out, n)
        t += f"file {hashlib.sha256(b).hexdigest()} {len(b)} {n}\n"
    open(os.path.join(out, "release.txt"), "w").write(t)
    print(t, end="")


if __name__ == "__main__":
    main(*sys.argv[1:]) if len(sys.argv) == 5 else sys.exit(__doc__)
