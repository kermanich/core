#!/usr/bin/env python3
"""Usage: notices.py <sources> <version> <day> <folder>

Writes what is inside the programs: kermanich-<version>.spdx.json (SPDX 2.3) and kermanich-<version>-licences.txt.
Reads what Cargo has fetched, and nothing from the network. Stops at a licence that is not in the list below, and at a
part whose licence text is nowhere."""
import hashlib, json, os, re, subprocess, sys
from html import unescape

# In the order in which we choose, where a part offers several.
GOOD = ["Apache-2.0", "MIT", "ISC", "BSD-3-Clause", "BSD-2-Clause", "BSD-1-Clause", "0BSD", "Zlib", "BSL-1.0",
        "Unicode-3.0", "BlueOak-1.0.0", "CDLA-Permissive-2.0", "Unlicense", "OpenSSL"]
TARGETS = ["aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu", "aarch64-unknown-linux-musl",
           "x86_64-unknown-linux-musl"]
MAC = ["aarch64-apple-darwin", "x86_64-apple-darwin"]
# Which programs of which repository are in a release, by package. The same list as in compile.sh.
REPOS = {"core": TARGETS + MAC, "node": TARGETS[:2], "postgres": TARGETS, "ui": TARGETS[:2], "aws": TARGETS[:2]}
# Parts that come without a text, looked at one by one, and the file in `licences` that says so.
WITHOUT = {"block2": "objc2.txt", "objc2": "objc2.txt", "objc2-encode": "objc2.txt", "objc2-foundation": "objc2.txt"}
NAMES = re.compile(r"^(licen[sc]e|copying|copyright|notice|unlicense)", re.I)
HERE = os.path.dirname(os.path.abspath(__file__))


def stop(text):
    sys.exit("notices: " + text)


def fine(expression):
    """Whether we may ship it. Old crates write `MIT/Apache-2.0`."""
    words = re.findall(r"\(|\)|[^\s()/]+|/", expression)
    def some():
        r = every()
        while words and words[0] in ("OR", "/"):
            words.pop(0)
            r = every() or r
        return r
    def every():
        r = one()
        while words and words[0] == "AND":
            words.pop(0)
            r = one() and r
        return r
    def one():
        w = words.pop(0)
        if w == "(":
            r = some()
            words.pop(0)
            return r
        if words and words[0] == "WITH":
            words.pop(0)
            return w in GOOD and words.pop(0) == "LLVM-exception"
        return w in GOOD
    return some()


def packages(repo, target, sources):
    """What is linked into the programs of a repository: its programs and what they use, without tests and what only
    helps to build."""
    m = json.loads(subprocess.run(["cargo", "metadata", "--locked", "--offline", "--format-version", "1",
        "--filter-platform", target], cwd=os.path.join(sources, repo), check=True, stdout=subprocess.PIPE).stdout)
    by = {p["id"]: p for p in m["packages"]}
    deps = {n["id"]: [d["pkg"] for d in n["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
            for n in m["resolve"]["nodes"]}
    todo = [i for i in m["workspace_members"] if any("bin" in t["kind"] for t in by[i]["targets"])]
    seen = set()
    while todo:
        i = todo.pop()
        if i not in seen:
            seen.add(i)
            todo += deps[i]
    return [by[i] for i in seen]


def texts(p):
    d = os.path.dirname(p["manifest_path"])
    names = sorted(n for n in os.listdir(d) if NAMES.match(n))
    found = []
    for n in names:
        f = os.path.join(d, n)
        for f in [f] if os.path.isfile(f) else sorted(os.path.join(f, x) for x in os.listdir(f)):
            if os.path.isfile(f):
                found.append(open(f, encoding="utf-8", errors="replace").read())
    if not found and "Apache-2.0" in p["license"]:
        # The author gave the name and no text, and this text is the same for everybody.
        found = [open(os.path.join(HERE, "..", "LICENSE"), encoding="utf-8").read()]
    if not found and p["name"] in WITHOUT:
        found = [open(os.path.join(HERE, "licences", WITHOUT[p["name"]]), encoding="utf-8").read()]
    return ["\n".join(l.rstrip() for l in t.replace("\r\n", "\n").strip("\n").split("\n")) for t in found]


def main(sources, version, day, out):
    all = {}
    for repo, targets in REPOS.items():
        for t in targets:
            for p in packages(repo, t, sources):
                if p["source"] is None:
                    continue
                e = all.setdefault((p["name"], p["version"]), (p, set()))
                e[1].add(repo)
    if len(all) < 50:
        stop(f"only {len(all)} parts, which cannot be right")
    groups, parts = {}, []
    def add(name, ver, licence, author, where, text, used, checksum=None):
        for t in text:
            groups.setdefault(t, []).append(f"{name} {ver}")
        parts.append((name, ver, licence, author, where, used, checksum))
    for (name, ver), (p, used) in sorted(all.items()):
        licence = p["license"] or stop(f"{name} {ver} names no licence")
        if not fine(licence):
            stop(f"{name} {ver} has the licence {licence}, which nobody has allowed. The list is in {__file__}")
        t = texts(p) or stop(f"{name} {ver} ({licence}) brings no licence text. Put one into core/release/licences")
        checksum = None
        ok = os.path.join(os.path.dirname(p["manifest_path"]), ".cargo-checksum.json")
        if os.path.exists(ok):
            checksum = json.load(open(ok)).get("package")
        add(name, ver, licence, ", ".join(p["authors"]), f"pkg:cargo/{name}@{ver}", t, used, checksum)
    root = subprocess.run(["rustc", "--print", "sysroot"], check=True, stdout=subprocess.PIPE, text=True).stdout.strip()
    rust = subprocess.run(["rustc", "--version"], check=True, stdout=subprocess.PIPE, text=True).stdout.split()[1]
    std = os.path.join(root, "share/doc/rust/COPYRIGHT-library.html")
    if not os.path.exists(std):
        stop(f"{std} is missing: the licences of Rust's standard library")
    html = open(std, encoding="utf-8").read()
    plain = re.sub(r"<(style|script|head).*?</\1>", "", html, flags=re.S)
    plain = re.sub(r"\n\s*\n+", "\n\n", unescape(re.sub(r"<[^>]+>", "", plain))).strip()
    add("rust-std", rust, "MIT OR Apache-2.0", "The Rust Project Developers", "https://github.com/rust-lang/rust", [plain], set(REPOS))
    musl = open(os.path.join(HERE, "licences/musl.txt"), encoding="utf-8").read().strip()
    add("musl", "1.2.5", "MIT", "Rich Felker, et al.", "https://musl.libc.org", [musl], {"core", "postgres"})
    vendor = os.path.join(sources, "ui/crates/ui/static/vendor")
    known = open(os.path.join(sources, "ui/DEPENDENCIES.md"), encoding="utf-8").read()
    xterm = open(os.path.join(vendor, "LICENSE.xterm"), encoding="utf-8").read().strip()
    for shown, name in [("xterm.js", "@xterm/xterm"), ("addon-fit", "@xterm/addon-fit")]:
        ver = re.search(r"^\| " + re.escape(shown) + r" \| ([\d.]+) \| MIT \|", known, re.M) or stop(f"{shown} is not in ui/DEPENDENCIES.md")
        add(name, ver[1], "MIT", "The xterm.js authors", f"pkg:npm/{name.replace('@', '%40')}@{ver[1]}", [xterm], {"ui"})
    tools = dict(l.strip().split("=", 1) for l in open(os.path.join(HERE, "toolchain")) if re.match(r"^[A-Z]+=", l))
    add("openbao", tools["OPENBAO"], "MPL-2.0", "OpenBao a Series of LF Projects, LLC", "https://github.com/openbao/openbao", [], {"archive"})
    add("gobgp", tools["GOBGP"], "Apache-2.0", "The GoBGP authors", "https://github.com/osrg/gobgp", [], {"archive"})
    restic = open(os.path.join(HERE, "licences/restic.txt"), encoding="utf-8").read().strip()
    add("restic", tools["RESTIC"], "BSD-2-Clause", "Alexander Neumann and the restic authors", "https://github.com/restic/restic", [restic], {"archive"})
    add("versitygw", tools["VERSITYGW"], "Apache-2.0", "Versity Software", "https://github.com/versity/versitygw", [], {"archive"})
    # `aws.types` is made from them.
    add("awscdk-service-spec", tools["SCHEMAS"][:12], "Apache-2.0", "Amazon.com, Inc. or its affiliates", "https://github.com/cdklabs/awscdk-service-spec",
        ["Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.\nLicensed under the Apache License, Version 2.0, whose text stands first here.\nChanged: kermanich reads the descriptions of types and writes them in a form of its own."], {"aws"})

    own = open(os.path.join(HERE, "../LICENSE"), encoding="utf-8").read().strip()
    t = f"kermanich {version}\n\nkermanich itself has the licence Apache-2.0, whose text stands first here. Its programs contain the parts of\nothers below. Where a part offers several licences, any of them may be chosen.\n\n"
    t += "Three programs of others lie next to ours in the archive for servers, unmodified and as separate programs:\n"
    t += f"- OpenBao {tools['OPENBAO']}, MPL-2.0. Its source is openbao-{tools['OPENBAO']}-source.tar.gz in the same release.\n"
    t += f"- GoBGP {tools['GOBGP']}, Apache-2.0: https://github.com/osrg/gobgp\n"
    t += f"- restic {tools['RESTIC']}, BSD-2-Clause: https://github.com/restic/restic. Its licence stands below.\n"
    t += f"The Versity S3 Gateway {tools['VERSITYGW']}, Apache-2.0, for `kermanich backup-server`, is a file of its own for each processor in the same release: https://github.com/versity/versitygw\n"
    t += "Where nothing else is said, the licence is in the archive of the program.\n\n"
    line = "=" * 100
    t += f"{line}\nkermanich\n{line}\n\n{own}\n\n"
    t += "All parts\n\n" + "".join(f"  {n} {v}: {l}\n" for n, v, l, *_ in parts) + "\n"
    for text, who in sorted(groups.items(), key=lambda g: (g[1][0], g[0])):
        t += f"{line}\n{', '.join(sorted(set(who)))}\n{line}\n\n{text}\n\n"
    open(os.path.join(out, f"kermanich-{version}-licences.txt"), "w", encoding="utf-8").write(t)

    ref = lambda n, v: "SPDXRef-" + re.sub(r"[^A-Za-z0-9.-]", "-", f"{n}-{v}")
    pk, rel = [], []
    commits = dict(l.split()[1:3] for l in open(os.path.join(sources, "commits")))
    for r in REPOS:
        pk.append({"SPDXID": ref("kermanich-" + r, version), "name": f"kermanich/{r}", "versionInfo": version, "licenseConcluded": "Apache-2.0", "licenseDeclared": "Apache-2.0",
            "copyrightText": "NOASSERTION", "filesAnalyzed": False, "downloadLocation": f"git+https://github.com/kermanich/{r}@{commits[r]}"})
        rel.append({"spdxElementId": "SPDXRef-DOCUMENT", "relationshipType": "DESCRIBES", "relatedSpdxElement": ref("kermanich-" + r, version)})
    for n, v, l, a, where, used, checksum in parts:
        e = {"SPDXID": ref(n, v), "name": n, "versionInfo": v, "licenseDeclared": l.replace(" / ", " OR ").replace("/", " OR "), "licenseConcluded": "NOASSERTION",
            "copyrightText": "NOASSERTION", "filesAnalyzed": False,
            "downloadLocation": f"https://crates.io/api/v1/crates/{n}/{v}/download" if where.startswith("pkg:cargo") else "NOASSERTION" if where.startswith("pkg:") else where}
        if where.startswith("pkg:"):
            e["externalRefs"] = [{"referenceCategory": "PACKAGE-MANAGER", "referenceType": "purl", "referenceLocator": where}]
        if checksum:
            e["checksums"] = [{"algorithm": "SHA256", "checksumValue": checksum}]
        pk.append(e)
        for r in sorted(used):
            both = (ref("kermanich-core", version), "DEPENDS_ON", ref(n, v)) if r == "archive" else (ref("kermanich-" + r, version), "CONTAINS", ref(n, v))
            rel.append(dict(zip(("spdxElementId", "relationshipType", "relatedSpdxElement"), both)))
    unique = hashlib.sha256(json.dumps([pk, rel], sort_keys=True).encode()).hexdigest()
    doc = {"spdxVersion": "SPDX-2.3", "dataLicense": "CC0-1.0", "SPDXID": "SPDXRef-DOCUMENT", "name": f"kermanich-{version}",
        "documentNamespace": f"https://github.com/kermanich/core/releases/download/v{version}/{unique}",
        "creationInfo": {"created": f"{day}T00:00:00Z", "creators": ["Organization: kermanich", "Tool: core/release/notices.py"]}, "packages": pk, "relationships": rel}
    with open(os.path.join(out, f"kermanich-{version}.spdx.json"), "w", encoding="utf-8") as f:
        json.dump(doc, f, indent=1, ensure_ascii=False)
        f.write("\n")
    print(f"{len(parts)} parts, {len(groups)} licence texts")


if __name__ == "__main__":
    main(*sys.argv[1:]) if len(sys.argv) == 5 else sys.exit(__doc__)
