#!/usr/bin/env python3
"""Tests of the scripts in this folder, with made-up programs and keys of the test. On Linux also Debian packages and apt."""
import functools, hashlib, http.server, importlib.util, io, os, re, shutil, subprocess, sys, tarfile, tempfile, threading, tomllib, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
MISSING = [p for p in ["dpkg-deb", "apt-ftparchive", "gpg", "gpgv", "apt-get", "xz"] if not shutil.which(p)]
# Stands for the list of the images of `kermanich-hello`.
INDEX = b"{}"
HELLO = "sha256:" + hashlib.sha256(INDEX).hexdigest()


def run(*a, ok=True, env={}, **k):
    r = subprocess.run([os.path.join(HERE, a[0]) if "/" not in a[0] and os.path.exists(os.path.join(HERE, a[0])) else a[0], *a[1:]],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=os.environ | env, **k)
    if ok != (r.returncode == 0):
        raise AssertionError(f"{a} ended with {r.returncode}:\n{r.stdout}")
    return r.stdout


def write(path, body, mode=0o644):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(body if isinstance(body, bytes) else body.encode())
    os.chmod(path, mode)


class Scripts(unittest.TestCase):
    def setUp(self):
        self.t = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.t)
        keys = ""
        for k in ["main", "spare", "thief"]:
            run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "", "-f", f"{self.t}/{k}")
            line = f"{k} " + " ".join(open(f"{self.t}/{k}.pub").read().split()[:2])
            keys += line + "\n" if k != "thief" else ""
            self.stranger = line.replace("thief", "main")
        write(f"{self.t}/keys", keys)
        self.keys = keys

    def built(self, to, inside=None, version="0.3.0", aws=("kermanich-broker-aws", "kermanich-engine-aws", "aws.types"), image=None, proxy=f"docker.io/envoyproxy/envoy@sha256:{'e' * 64}", database=None, named=None, ok=True):
        tools = dict(re.findall(r"^([A-Z]+)=(.*)$", open(f"{HERE}/toolchain").read(), re.M))
        servers = ["kermanich", "kermanich-core", "kermanich-courier", "kermanich-node", "kermanich-hold", "kermanich-engine-postgres", "kermanich-ui", "manifest.json"]
        image, tar = image or HELLO, io.BytesIO()
        no_image = re.search(r'NO_IMAGE: &str =\s*"([^"]+)"', open(f"{HERE}/../crates/control/src/starter.rs").read())[1]
        with tarfile.open(fileobj=tar, mode="w") as t:
            i = tarfile.TarInfo("blobs/" + HELLO.replace(":", "/"))
            i.size = len(INDEX)
            t.addfile(i, io.BytesIO(INDEX))
        body = f"#!/bin/sh\necho kermanich {version}\n# {inside or self.keys}\n# ghcr.io/kermanich/hello@{image}\n# {no_image}\n# {proxy}\n# docker.io/library/postgres@sha256:{'d' * 64}"
        engine = body + "".join(f"\n# docker.io/library/postgres@{x}" for x in (named if named is not None else [database] if database else []))
        for cpu in ["amd64", "arm64"]:
            for n in servers:
                write(f"{to}/built/server-linux-{cpu}/{n}", engine if n == "kermanich-engine-postgres" else body, 0o755)
            for n in aws:
                write(f"{to}/built/server-linux-{cpu}/{n}", body, 0o755)
            write(f"{to}/built/server-linux-{cpu}/images.tar", tar.getvalue())
            write(f"{to}/built/cli-linux-{cpu}/kermanich", body, 0o755)
            write(f"{to}/built/cli-macos-{cpu}/kermanich", body, 0o755)
            write(f"{to}/others/openbao_{tools['OPENBAO']}_linux_{cpu}.tar.gz", "bao")
            write(f"{to}/others/gobgp_{tools['GOBGP']}_linux_{cpu}.tar.gz", "bgp")
            write(f"{to}/others/restic_{tools['RESTIC']}_linux_{cpu}", "restic")
        write(f"{to}/others/openbao-{tools['OPENBAO']}-source.tar.gz", "source")
        for cpu in ("x86_64", "arm64"):
            write(f"{to}/others/versitygw_v{tools['VERSITYGW']}_Linux_{cpu}.tar.gz", "s3")
        if database:
            write(f"{to}/built/postgres", database + "\n")
        commits = "".join(f"commit {r} {'%040x' % i}\n" for i, r in enumerate(["sdk", "core", "node", "postgres", "ui", "aws"]))
        for n, b in [("hello", HELLO + "\n"), ("version", version + "\n"), ("day", "2026-12-20\n"), ("compiler-linux", "rustc 1.100.1\n"), ("compiler-macos", "rustc 1.100.1\n"), ("commits", commits)]:
            write(f"{to}/built/{n}", b)
        write(f"{to}/papers/kermanich-{version}-licences.txt", "licences")
        write(f"{to}/papers/kermanich-{version}.spdx.json", "{}")
        said = run(sys.executable, "-I", f"{HERE}/assemble.py", f"{to}/built", f"{to}/others", f"{to}/papers", f"{to}/out", ok=ok)
        return f"{to}/out" if ok else said

    def sign(self, file, purpose="release@kermanich", key="main", ok=True):
        return run("sign-file.sh", file, purpose, f"{self.t}/{key}", ok=ok, env={"KEYS": f"{self.t}/keys"})

    def test_two_builds_are_the_same_or_nothing_is_signed(self):
        a, b = self.built(f"{self.t}/a"), self.built(f"{self.t}/b")
        self.assertIn("the same: ", run("compare.sh", a, b))
        self.assertIn("one folder", run("compare.sh", a, a, ok=False))
        c = self.built(f"{self.t}/c", inside=self.keys + "# evil")
        out = run("compare.sh", a, c, ok=False)
        self.assertIn("nothing may be signed", out)
        self.assertRegex(out, r"Files .*kermanich-core.* differ")
        os.remove(f"{b}/kermanich-0.3.0.spdx.json")
        self.assertIn("only in one: kermanich-0.3.0.spdx.json", run("compare.sh", a, b, ok=False))
        # Changed after it was built, in both in the same way: release.txt does not agree any more.
        for d in [a, f"{self.t}/d"]:
            if d != a:
                shutil.copytree(a, d)
            else:
                write(f"{a}/kermanich-0.3.0-licences.txt", "other")
        self.assertIn("nothing may be signed", run("compare.sh", a, f"{self.t}/d", ok=False))

    def test_archives_say_nothing_about_who_made_them(self):
        a = self.built(f"{self.t}/a")
        with tarfile.open(f"{a}/kermanich-0.3.0-linux-arm64.tar.gz") as t:
            m = t.getmembers()
        self.assertEqual({(i.uid, i.gid, i.uname, i.gname, i.mtime) for i in m}, {(0, 0, "", "", 1797724800)})
        self.assertEqual([i.name for i in m], sorted(i.name for i in m))
        self.assertTrue({"kermanich", "manifest.json", "LICENSE", "LICENCES.txt"} <= {i.name for i in m})

    def test_the_parts_for_aws_come_together_or_not_at_all(self):
        def inside(d):
            with tarfile.open(f"{d}/kermanich-0.3.0-linux-amd64.tar.gz") as t:
                return {i.name: i.mode for i in t.getmembers()}
        a = inside(self.built(f"{self.t}/a"))
        self.assertEqual((a["kermanich-broker-aws"], a["kermanich-engine-aws"], a["aws.types"]), (0o755, 0o755, 0o644))
        b = inside(self.built(f"{self.t}/b", aws=()))
        self.assertEqual(set(a) - set(b), {"kermanich-broker-aws", "kermanich-engine-aws", "aws.types"})
        for n, some in enumerate([["aws.types"], ["kermanich-broker-aws", "kermanich-engine-aws"]]):
            self.assertIn("server-linux-amd64 has", self.built(f"{self.t}/c{n}", aws=some, ok=False))

    @unittest.skipUnless(shutil.which("cargo"), "needs cargo")
    def test_no_build_takes_old_code_for_new(self):
        """Cargo compares times. The files of a tag have the time of its commit, which may be older than what a build
        before has left. So the same time with another content has to give another program."""
        tree, work = f"{self.t}/tree", f"{self.t}/work"
        os.makedirs(work)
        for n in ["build.sh", "sources.sh", "toolchain"]:
            body = open(f"{HERE}/{n}").read()
            self.assertTrue(n != "build.sh" or "$(cd /var/tmp &&" in body)
            write(f"{tree}/core/release/{n}", body.replace("$(cd /var/tmp &&", f"$(cd {work} &&"), 0o755)
        write(f"{tree}/core/release/compile.sh", """set -e; w=$(cd "$2/.." 2>/dev/null && pwd || dirname "$2")
            cd "$w/src/node"; CARGO_TARGET_DIR=$w/target cargo build --quiet --offline --release; mkdir -p "$2/x"; cp "$w/target/release/said" "$2/x/kermanich"
            """)
        write(f"{tree}/node/Cargo.toml", '[package]\nname = "said"\nedition = "2024"\n[workspace]\n')
        write(f"{tree}/sdk/crates/proto/src/version.rs", 'macro_rules! name {\n    () => {\n        "0.3.0"\n    };\n}\n')
        day = "2026-01-01 12:00 +0000"
        env = dict(GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1", GIT_AUTHOR_DATE=day, GIT_COMMITTER_DATE=day, WITHOUT_AWS="1", ROOM_GB="0")
        git = lambda r, *a: run("git", "-C", f"{tree}/{r}", "-c", "user.name=test", "-c", "user.email=test@example.com", *a, env=env)
        repositories = ["sdk", "core", "node", "postgres", "ui", "aws"]
        for r in repositories:
            os.makedirs(f"{tree}/{r}", exist_ok=True)
            git(r, "init", "-q")
        # TRY=1 keeps what an earlier build has left, so it has the same danger.
        for what, more in [("tree", {}), ("0.3.0", {}), ("0.3.0", {"TRY": "1"})]:
            # Not of the same length, or Git may take them for the same too: it looks at time and size.
            for word in ["one", "another"]:
                write(f"{tree}/node/src/main.rs", f'fn main() {{ println!("{what} {word}") }}\n')
                os.utime(f"{tree}/node/src/main.rs", (1767268800, 1767268800))
                for r in repositories:
                    git(r, "add", "-A")
                    git(r, "commit", "-q", "--allow-empty", "-m", word)
                    git(r, "tag", "-f", "v0.3.0")
                run("bash", f"{tree}/core/release/build.sh", "--here", what, f"{self.t}/{what}-{word}", env=env | more)
                self.assertEqual(run(f"{self.t}/{what}-{word}/x/kermanich"), f"{what} {word}\n")
                self.assertEqual(os.path.exists(f"{self.t}/{what}-{word}/try"), bool(more))
        no = subprocess.run(["bash", f"{HERE}/assemble.sh", "0.3.0", f"{self.t}/0.3.0-another", self.t, f"{self.t}/none"], capture_output=True, text=True)
        self.assertIn("built with TRY=1", no.stderr)

    def test_the_image_to_begin_with_is_the_one_in_the_archive(self):
        with tarfile.open(self.built(f"{self.t}/a") + "/kermanich-0.3.0-linux-arm64.tar.gz") as t:
            self.assertEqual(t.getmember("images.tar").mode, 0o644)
        self.assertIn("names the image", self.built(f"{self.t}/b", image="sha256:" + "1" * 64, ok=False))
        self.assertIn("names the image", self.built(f"{self.t}/c", image="sha256:" + "0" * 64, ok=False))

    def test_the_list_names_the_proxy_of_the_agents(self):
        said = open(self.built(f"{self.t}/a") + "/release.txt").read().splitlines()
        self.assertIn(f"proxy docker.io/envoyproxy/envoy@sha256:{'e' * 64}", said)
        # `release get` would fetch one, and the agent would ask for another.
        self.assertIn("and not one", self.built(f"{self.t}/b", proxy="none", ok=False))
        two = " ".join(f"docker.io/envoyproxy/envoy@sha256:{c * 64}" for c in "ab")
        self.assertIn("and not one", self.built(f"{self.t}/c", proxy=two, ok=False))

    def test_github_runs_every_part_of_the_check(self):
        text, flow = open(f"{HERE}/check.sh").read(), open(f"{HERE}/../.github/workflows/test.yml").read()
        parts = re.search(r'^PARTS="(.*)"$', text, re.M)[1].split()
        self.assertEqual(re.search(r"^ +part: \[(.*)\]$", flow, re.M)[1].split(", "), parts)
        self.assertIn("PART: ${{ matrix.part }}", flow)
        self.assertNotIn("continue-on-error", flow)
        for p in parts:
            self.assertIn(f"if part {p}; then", text)
        # A wrong name is no reason to test nothing and to say that all is good.
        self.assertIn("there is no part", run("check.sh", "core", env={"PART": "test"}, ok=False))

    def test_the_engine_names_the_database_of_the_archive_or_none(self):
        """An engine that names an image of ours accepts `class: production`."""
        # The list of `kermanich-hello` stands for our image here: it is in the archive, and nothing else is.
        self.built(f"{self.t}/a", database=HELLO)
        for n, (database, named, says) in enumerate([
            (None, [HELLO], "names the images"),  # opens the class, and nobody meant to
            (HELLO, [], "names the images"),
            (HELLO, [HELLO, "sha256:" + "2" * 64], "names the images"),
            ("sha256:" + "3" * 64, None, "lacks sha256:333"),
        ]):
            self.assertIn(says, self.built(f"{self.t}/b{n}", database=database, named=named, ok=False))

    def test_no_release_opens_what_is_not_finished(self):
        write(f"{self.t}/parts/config-amd64.json", "{}")
        env = {"WITHOUT_AWS": "1", "POSTGRES": f"{self.t}/parts"}
        self.assertIn("no release may open it", run("build.sh", "0.3.0", f"{self.t}/out", env=env, ok=False))
        self.assertIn("is not whole", run("build.sh", "tree", f"{self.t}/out", env=env | {"POSTGRES": self.t}, ok=False))
        self.assertFalse(os.path.exists(f"{self.t}/out"))

    def test_nothing_of_ours_needs_an_image_from_docker_hub(self):
        """Whoever begins with kermanich gets everything from one place, and nobody counts their downloads. What stands here
        still comes from there. A line that is no longer true fails as well."""
        still = {
            "core/release/toolchain": "the compiler",
            "node/crates/node/src/settings.rs": "Envoy, as its authors publish it",
            "node/crates/test-core/src/make.rs": "tests of the agent that need a shell and a real web server",
            "postgres/src/names.rs": "Postgres of `class: dev`, as its makers publish it",
            "postgres/e2e/one-copy/run.sh": "Postgres", "postgres/e2e/backup/run.sh": "Postgres",
            "core/e2e/members/join.sh": "a shell that prints a secret from a file",
            "core/e2e/members/lost.sh": "the same, and a program that goes on without its key",
            "core/e2e/testing/shop/counter.yaml": "a shell that counts on a disk",
            "core/e2e/aws/real/volume.yaml": "a shell that writes to a disk and says how large it is",
            # Until these pages use our own.
            "core/docs/develop/packages.md": "", "core/docs/develop/look-inside.md": "",
            "core/docs/operate/dead-machine.md": "", "core/docs/operate/restore.md": "", "core/docs/alerts/volumes-full.md": "",
            "core/docs/operate/dead-disk.md": "",
            **{f"core/docs/develop/{p}.md": "" for p in ["database", "health", "jobs", "settings"]},
        }
        root, found = os.path.abspath(f"{HERE}/../.."), set()
        repos = [r for r in ["core", "sdk", "node", "postgres", "ui", "aws"] if os.path.isdir(f"{root}/{r}")]
        for r in repos:
            for d, folders, files in os.walk(f"{root}/{r}"):
                folders[:] = [f for f in folders if f not in ("target", ".git", "vendor")]
                # What engines of earlier releases wrote, word for word. A test compares it, and nothing loads the image.
                if os.path.relpath(d, root) == "postgres/tests/published":
                    folders[:] = []
                for n in files:
                    p = os.path.join(d, n)
                    if os.path.islink(p) or os.path.getsize(p) > 4 << 20:
                        continue
                    for image in re.findall(rb"([\w./:-]+)(?:@sha256:[0-9a-f]{64}|@sha256:\\)", open(p, "rb").read()):
                        host, slash, _ = image.decode().partition("/")
                        if not slash or host == "docker.io" or not re.search(r"[.:]", host):
                            found.add(os.path.relpath(p, root))
        self.assertEqual(sorted(found), sorted(f for f in still if f.split("/")[0] in repos))

    def test_curl_reads_no_file_of_the_user(self):
        """`curl` can take settings and logins from files in the home folder of whoever runs it. Ours never does: `-q` comes
        first, which leaves the settings out, and nothing asks for the logins. Lines that people read are not calls."""
        root, bad, seen = os.path.abspath(f"{HERE}/../.."), [], 0
        call = re.compile(r"""(?<![\w.-])curl(?=\s+["'$@-]|\s+https?:)(\s+-q\s)?""")
        rust = re.compile(r"""Command::new\("(?:[\w/]*/)?curl"\)(.{0,600})""", re.S)
        for r in ["core", "sdk", "node", "postgres", "ui", "aws"]:
            for d, folders, files in os.walk(f"{root}/{r}/"):
                folders[:] = [f for f in folders if f not in ("target", ".git", "vendor", "node_modules")]
                for n in files:
                    p = os.path.join(d, n)
                    if os.path.islink(p) or not n.endswith((".rs", ".sh", ".in", ".py", ".yml", ".yaml")):
                        continue
                    text = open(p, encoding="utf8").read()
                    # This word is made of two here, so that this file does not find itself.
                    if "--net" "rc" in text or (n != "install.sh.in" and "--no-net" "rc" in text):
                        bad.append(f"{p}: a file with logins")
                    for m in rust.finditer(text):
                        seen += 1
                        first = re.search(r'"([^"]*)"', re.sub(r"//.*", "", m[1]))
                        if not first or first[1] != "-q" or '"-n"' in m[1]:
                            bad.append(f"{p}: {m[0][:80]}")
                    for l in text.splitlines():
                        if l.lstrip().startswith(("#", "//")):
                            continue
                        for m in call.finditer(l):
                            seen += 1
                            words = re.split(r"[|;&]", l[m.end():])[0].split()
                            # `-n` is the short word for the file with logins.
                            if not m[1] or any(re.fullmatch(r"-[A-Za-z]*n[A-Za-z]*", w) for w in words):
                                bad.append(f"{p}: {l.strip()[:120]}")
        self.assertEqual(bad, [])
        self.assertGreater(seen, 40)

    def test_types_of_aws_are_those_of_the_commit(self):
        folder = "sources/CloudFormationSchema/us-east-1"
        there = {"aws-s3-bucket.json": b'{"typeName": "AWS::S3::Bucket"}', "aws-sqs-queue.json": b'{"typeName": "AWS::SQS::Queue"}'}
        git = lambda *a: run("git", "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", *a, cwd=f"{self.t}/repo", env={"GIT_CONFIG_GLOBAL": "/dev/null"}).strip()
        os.mkdir(f"{self.t}/repo")
        git("init", "-q")
        named = lambda b: f"version https://git-lfs.github.com/spec/v1\noid sha256:{hashlib.sha256(b).hexdigest()}\nsize {len(b)}\n"
        for n, b in there.items():
            write(f"{self.t}/repo/{folder}/{n}", named(b))
        git("add", "."), git("commit", "-qm", "x")
        first = git("rev-parse", "HEAD")
        class Quiet(http.server.SimpleHTTPRequestHandler):
            log_message = lambda *a: None
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=f"{self.t}/files"))
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close), self.addCleanup(server.shutdown)
        def get(to, commit, ok=True):
            for n, b in there.items():
                write(f"{self.t}/files/{commit}/{folder}/{n}", b)
            return run("schemas.sh", f"{self.t}/{to}", ok=ok, env={"SCHEMAS_GIT": f"file://{self.t}/repo", "SCHEMAS_FILES": f"http://127.0.0.1:{server.server_port}", "SCHEMAS_COMMIT": commit})
        self.assertIn("2 types", get("one.zip", first))
        get("two.zip", first)
        read = lambda n: open(f"{self.t}/{n}", "rb").read()
        self.assertEqual(read("one.zip"), read("two.zip"))
        self.assertIn("exists already", get("one.zip", first, ok=False))
        good = dict(there)
        for bad in [good["aws-s3-bucket.json"].replace(b"S3", b"S4"), good["aws-s3-bucket.json"] + b" "]:
            there["aws-s3-bucket.json"] = bad
            self.assertIn("is not the file that the commit names", get("bad.zip", first, ok=False))
        there = good
        write(f"{self.t}/repo/{folder}/aws-s3-bucket.json", "{}")
        git("commit", "-qam", "y")
        self.assertIn("does not name a checksum", get("bad.zip", git("rev-parse", "HEAD"), ok=False))
        self.assertFalse(os.path.exists(f"{self.t}/bad.zip"))

    def test_a_program_with_another_key_is_never_signed(self):
        a = self.built(f"{self.t}/a")
        self.assertIn("6 programs know the two keys", run("check-keys.py", a, f"{self.t}/keys"))
        b = self.built(f"{self.t}/b", inside=self.keys + self.stranger)
        self.assertIn("knows a key that is not ours", run("check-keys.py", b, f"{self.t}/keys", ok=False))
        c = self.built(f"{self.t}/c", inside=self.keys.splitlines()[0])
        self.assertIn("does not know: spare", run("check-keys.py", c, f"{self.t}/keys", ok=False))
        d = self.built(f"{self.t}/d", inside=self.keys + "0.3.0-dev")
        self.assertIn("is no release", run("check-keys.py", d, f"{self.t}/keys", ok=False))
        write(f"{self.t}/one", self.keys.splitlines()[0])
        self.assertIn("one main and one spare", run("check-keys.py", a, f"{self.t}/one", ok=False))

    def test_nothing_for_tests_is_ever_signed(self):
        def tar(files, mode="w"):
            b = io.BytesIO()
            with tarfile.open(fileobj=b, mode=mode) as t:
                for n, body, may in files:
                    i = tarfile.TarInfo(n)
                    i.size, i.mode = len(body), may
                    t.addfile(i, io.BytesIO(body))
            return b.getvalue()

        def blob(body):
            return "blobs/sha256/" + hashlib.sha256(body).hexdigest(), body, 0o644

        def refused(name, said, change):
            out = self.built(f"{self.t}/{name}")
            f = f"{out}/kermanich-0.3.0-linux-amd64.tar.gz"
            with tarfile.open(f) as t:
                files = [(m.name, t.extractfile(m).read(), m.mode) for m in t]
            write(f, tar(change(files), "w:gz"))
            self.assertIn(said, run("check-keys.py", out, f"{self.t}/keys", ok=False), name)

        image = lambda *more: lambda files: [(n, tar([blob(b"{}"), *more]) if n == "images.tar" else b, m) for n, b, m in files]
        layer = lambda *files: blob(tar(files, "w:gz"))
        refused("beside", "acme-sim does not belong there", lambda f: [*f, ("acme-sim", b"x", 0o755)])
        refused("layer", "the program usr/local/bin/acme-sim belongs in no image", image(layer(("usr/local/bin/acme-sim", b"x", 0o755))))
        refused("hidden", "the program usr/share/data belongs in no image", image(layer(("usr/share/data", b"\x7fELF", 0o644))))
        refused("odd", "nobody can read blobs/sha256/", image(blob(b"what is this")))
        refused("linked", "kermanich-core: has crates/acme/src/sim.rs in it", lambda f: [(n, b + b"crates/acme/src/sim.rs" if n == "kermanich-core" else b, m) for n, b, m in f])
        refused("agent", "kermanich-hello: has crates/dns/src/sim.rs in it", image(layer(("usr/local/bin/kermanich-hello", b"crates/dns/src/sim.rs", 0o755))))
        a = self.built(f"{self.t}/a")
        write(f"{a}/acme-sim", "x")
        self.assertIn("acme-sim: does not belong in a release", run("check-keys.py", a, f"{self.t}/keys", ok=False))

    def test_every_simulator_is_known_to_the_check(self):
        """Code that is there only with a `feature` for tests has to have a name by which check-keys.py finds it."""
        text = open(f"{HERE}/check-keys.py").read()
        known = re.compile("".join(re.findall(r'rb"(.*)"', text[text.index("FOR_TESTS = "):text.index("def for_tests")])))
        root, found = os.path.realpath(f"{HERE}/../.."), 0
        for r in ["sdk", "core", "node", "postgres", "ui", "aws"]:
            for at, dirs, files in os.walk(f"{root}/{r}"):
                dirs[:] = [d for d in dirs if d not in ("target", ".git", "node_modules")]
                for f in (f"{at}/{f}" for f in files if f.endswith(".rs")):
                    if "/examples/" in f:
                        self.assertTrue(known.search(os.path.relpath(f, f"{root}/{r}")), f)
                        found += 1
                    for m in re.findall(r'#\[cfg\((?:any\(test, )?feature = "[^"]+"\)+\]\s*(?:pub(?:\([a-z]+\))? )?mod (\w+);', open(f).read()):
                        path = f"{os.path.relpath(at, f'{root}/{r}')}/{m}.rs"
                        self.assertTrue(known.search(path), f"{path} is only for tests, and check-keys.py would not notice it")
                        found += 1
        if os.path.isdir(f"{root}/aws"):
            self.assertGreater(found, 6)

    def test_only_our_keys_sign(self):
        f = f"{self.t}/release.txt"
        write(f, "x")
        self.assertIn("signed by the main key", self.sign(f))
        self.assertIn("signed by the spare key", self.sign(f, key="spare"))
        self.assertIn("not in core/release/keys", self.sign(f, key="thief", ok=False))
        self.assertFalse(os.path.exists(f + ".sig"))
        self.assertIn("unknown purpose", self.sign(f, purpose="git", ok=False))

    def test_list_of_releases(self):
        g = f"{self.t}/get"
        os.mkdir(g)
        change = lambda *a, ok=True, key="main": run("index.sh", g, f"{self.t}/{key}", *a, ok=ok, env={"KEYS": f"{self.t}/keys"})
        read = lambda: open(f"{g}/index.txt").read()
        self.assertIn("no version would be left", change(ok=False))
        change("--add", "0.3.0", "--today", "2026-12-20")
        self.assertEqual(read(), "kermanich index 1\nnumber 1\nmade 2026-12-20\nuntil 2027-04-19\nnewest 0.3.0\nversion 0.3.0\n")
        change("--add", "0.3.10")
        change("--add", "0.3.9")
        self.assertIn("newest 0.3.10\nversion 0.3.0\nversion 0.3.9\nversion 0.3.10\n", read())
        before = read()
        for bad in [["--add", "0.3.9"], ["--add", "1.0"], ["--withdraw", "0.3.10"], ["--withdraw", "0.3.10", "--use", "0.4.0", "--why", "x"],
                    ["--withdraw", "0.3.10", "--use", "0.3.10", "--why", "x"], ["--withdraw", "0.3.10", "--use", "0.3.9", "--why", "a\nended b"], ["--end", "x"], ["--newest", "0.5.0"]]:
            change(*bad, ok=False)
        change("--add", "0.4.0", key="thief", ok=False)
        self.assertEqual(read(), before)
        change("--withdraw", "0.3.10", "--use", "0.3.9", "--why", "it loses logs")
        self.assertIn("number 4\n", read())
        self.assertIn("newest 0.3.9\n", read())
        self.assertIn("withdrawn 0.3.10 use 0.3.9 why it loses logs\n", read())
        change("--end", "SHA256:" + "a" * 43, key="spare")
        self.assertIn("withdrawn 0.3.10", read())

    def test_licences_agree(self):
        allowed = set(tomllib.load(open(f"{HERE}/deny.toml", "rb"))["licenses"]["allow"]) - {"Apache-2.0 WITH LLVM-exception"}
        spec = importlib.util.spec_from_file_location("notices", f"{HERE}/notices.py")
        n = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(n)
        self.assertEqual(allowed, set(n.GOOD))
        for good in ["MIT", "MIT OR GPL-3.0", "MIT/Apache-2.0", "(MIT OR Apache-2.0) AND Unicode-3.0", "Apache-2.0 WITH LLVM-exception OR MIT", "GPL-2.0 OR (MIT AND ISC)"]:
            self.assertTrue(n.fine(good), good)
        for bad in ["GPL-3.0", "MIT AND GPL-3.0", "MPL-2.0", "(MIT OR ISC) AND AGPL-3.0", "Apache-2.0 WITH other", "LGPL-2.1 OR SSPL-1.0"]:
            self.assertFalse(n.fine(bad), bad)

    def test_homebrew(self):
        a = self.built(f"{self.t}/a")
        self.assertIn("not signed", run("brew.sh", a, ok=False))
        self.sign(f"{a}/release.txt")
        f = run("brew.sh", a)
        self.assertEqual(len(set(re.findall(r'sha256 "([0-9a-f]{64})"', f))), 1)  # the made-up programs are all the same
        self.assertEqual(len(set(re.findall(r'url "(.*)"', f))), 4)
        if shutil.which("ruby"):
            subprocess.run(["ruby", "-c"], input=f, text=True, check=True, stdout=subprocess.DEVNULL)

    def test_apt_says_what_is_missing_before_it_makes_anything(self):
        os.makedirs(f"{self.t}/bin")
        os.makedirs(f"{self.t}/none")
        for p in ["bash", "dirname", "mkdir"]:
            os.symlink(shutil.which(p), f"{self.t}/bin/{p}")
        for p in ["apt-ftparchive", "gzip", "gpg"]:
            write(f"{self.t}/bin/{p}", "#!/bin/sh\n")
            os.chmod(f"{self.t}/bin/{p}", 0o755)
        said = run("apt.sh", f"{self.t}/none", f"{self.t}/get", "a key", ok=False, env={"PATH": f"{self.t}/bin"})
        self.assertIn("missing: xz. On Debian and Ubuntu: sudo apt-get install", said)
        self.assertFalse(os.path.exists(f"{self.t}/get"))

    @unittest.skipIf(MISSING, f"missing: {', '.join(MISSING)}")
    def test_debian_packages_and_apt(self):
        a = self.built(f"{self.t}/a")
        self.assertIn("not signed", run("debs.sh", a, f"{self.t}/x", ok=False))
        self.sign(f"{a}/release.txt")
        run("debs.sh", a, f"{self.t}/debs")
        run("debs.sh", a, f"{self.t}/again")
        names = sorted(os.listdir(f"{self.t}/debs"))
        self.assertEqual(names, [f"kermanich-{w}_0.3.0_{c}.deb" for w in ["cli", "server"] for c in ["amd64", "arm64"]])
        for n in names:
            self.assertEqual(open(f"{self.t}/debs/{n}", "rb").read(), open(f"{self.t}/again/{n}", "rb").read(), n)
        gone = f"{self.t}/x2"
        run("dpkg-deb", "-x", f"{self.t}/debs/kermanich-server_0.3.0_arm64.deb", gone)
        self.assertEqual(sorted(os.listdir(f"{gone}/usr/lib/kermanich/release")), ["kermanich-0.3.0-linux-arm64.tar.gz", "release.txt", "release.txt.sig"])
        gpg = {"GNUPGHOME": f"{self.t}/gpg"}
        os.mkdir(gpg["GNUPGHOME"], 0o700)
        self.addCleanup(run, "gpgconf", "--homedir", gpg["GNUPGHOME"], "--kill", "all")
        make = lambda n: run("gpg", "--batch", "--quiet", "--pinentry-mode", "loopback", "--passphrase", "", "--quick-generate-key", n, "ed25519", "sign", "1y", env=gpg)
        make("test"), make("stranger")
        prints = [l.split(":")[9] for l in run("gpg", "--list-keys", "--with-colons", env=gpg).splitlines() if l.startswith("fpr")]
        run("apt.sh", f"{self.t}/debs", f"{self.t}/get", prints[0], env=gpg)
        # What the real apt says, with folders of its own.
        def apt(*c):
            s = f"{self.t}/apt"
            shutil.rmtree(s, ignore_errors=True)
            for d in ["lists/partial", "cache/archives/partial", "etc"]:
                os.makedirs(f"{s}/{d}")
            write(f"{s}/etc/sources.list", f"deb [arch=arm64 signed-by={self.t}/get/apt/kermanich.gpg] file:{self.t}/get/apt stable main\n")
            write(f"{s}/etc/status", "")
            o = [f"Dir::State::lists={s}/lists", f"Dir::Cache={s}/cache", f"Dir::Etc::sourcelist={s}/etc/sources.list", "Dir::Etc::sourceparts=-", f"Dir::State::status={s}/etc/status",
                 "APT::Architecture=arm64", "APT::Architectures::=arm64", "APT::Sandbox::User=", "Debug::NoLocking=1"]
            o = [x for v in o for x in ("-o", v)]
            up = subprocess.run(["apt-get", *o, "update", "--error-on=any"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
            if up.returncode or not c:
                return up.returncode, up.stdout
            r = subprocess.run(["apt-get", *o, *c], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
            return r.returncode, r.stdout
        code, out = apt("install", "-s", "kermanich-server")
        self.assertEqual(code, 0, out)
        self.assertRegex(out, r"Inst kermanich-cli \(0\.3\.0")
        lists = f"{self.t}/get/apt/dists/stable"
        good = open(f"{lists}/InRelease").read()
        write(f"{lists}/InRelease", good.replace("Suite: stable", "Suite: Stable"))
        self.assertNotEqual(apt()[0], 0)
        write(f"{lists}/InRelease", good)
        packages = open(f"{lists}/main/binary-arm64/Packages").read()
        for f in ["Packages.gz", "Packages.xz"]:
            os.remove(f"{lists}/main/binary-arm64/{f}")
        write(f"{lists}/main/binary-arm64/Packages", packages.replace("0.3.0", "0.3.1"))
        self.assertNotEqual(apt()[0], 0)
        # Signed by somebody else.
        run("apt.sh", "--sign", f"{self.t}/get/apt", prints[1], env=gpg)
        write(f"{self.t}/get/apt/kermanich.gpg", subprocess.run(["gpg", "--export", prints[0]], env=os.environ | gpg, stdout=subprocess.PIPE).stdout)
        self.assertNotEqual(apt()[0], 0)

    def action(self, code=2, ok=True, comments="", head="abc", **env):
        """Runs the action with programs that only write down how they were called."""
        a, w = tempfile.mkdtemp(dir=self.t), tempfile.mkdtemp(dir=self.t)
        shutil.copy(f"{HERE}/action/run.sh", a)
        fake = f"""#!/bin/sh
echo "kermanich $*" >> {a}/calls
case $1 in plan) while [ $# -gt 0 ]; do [ "$1" != --output ] || echo "the plan" > "$2"; shift; done; exit {code};; esac
[ "$1 $2" != "ci login" ] || echo "$KERMANICH_REMOTE" > {a}/remote
"""
        write(f"{a}/fake", fake, 0o755)
        write(f"{a}/install.sh", f'echo "install $*" >> {a}/calls\nmkdir -p "$2"\ncp {a}/fake "$2/kermanich"\n')
        write(f"{a}/bin/gh", f"""#!/bin/sh
echo "gh $*" >> {a}/calls
case "$*" in *head.sha*) echo {head};; *--paginate*) echo {comments};; *body=@*) cat "${{6#body=@}}" > {a}/comment;; esac
""", 0o755)
        for t in ["one", "two words; touch bad", "$(touch bad)"]:
            write(f"{w}/targets/{t}/target.yaml", "target: x")
        write(f"{w}/targets/no/readme", "")
        for f in ["output", "summary"]:
            write(f"{a}/{f}", "")
        base = dict(GITHUB_EVENT_NAME="pull_request", GITHUB_REPOSITORY="acme/shop", FROM="acme/shop", PULL="7", HEAD="abc", TARGETS="targets/*",
            SERVER="kj1.x", RULE="shop", PRIVATE="true", GITHUB_OUTPUT=f"{a}/output", GITHUB_STEP_SUMMARY=f"{a}/summary", RUNNER_TEMP=a,
            PATH=f"{a}/bin:" + os.environ["PATH"])
        out = run(f"{a}/run.sh", ok=ok, env=base | env, cwd=w)
        self.assertFalse(os.path.exists(f"{w}/bad"), "a name of a folder was run")
        read = lambda n: open(f"{a}/{n}").read() if os.path.exists(f"{a}/{n}") else ""
        if read("remote"):
            self.assertFalse(os.path.exists(read("remote").strip()), "the key of the job is still there")
        return out, read("calls"), read("output"), read("comment")

    def test_action_plans_and_comments(self):
        out, calls, result, comment = self.action(VERSION="0.3.1")
        self.assertIn("--version 0.3.1", calls)
        self.assertIn("./targets/$(touch bad) ./targets/one ./targets/two words; touch bad --format github", calls)
        self.assertIn("ci login --server kj1.x --rule shop", calls)
        self.assertIn("result=changes", result)
        self.assertEqual(comment, "the plan\n\n<!-- kermanich shop -->\n")
        self.assertIn("gh api -X POST repos/acme/shop/issues/7/comments", calls)
        self.assertNotIn("--counts", calls)
        self.assertIn("gh api -X PATCH repos/acme/shop/issues/comments/42", self.action(comments="42")[1])
        # A plan of an old commit does not take the place of the newer one.
        self.assertEqual(self.action(head="def")[3], "")
        for code, word, ok in [(0, "nothing", True), (3, "approval", True), (1, "broken", False)]:
            self.assertIn(f"result={word}", self.action(code=code, ok=ok)[2])
        self.assertIn("result=approval", self.action(code=3, ok=False, STRICT="true")[2])

    def test_action_gives_nothing_to_strangers(self):
        for event in ["pull_request_target", "workflow_run", "issue_comment"]:
            _, calls, _, _ = self.action(ok=False, GITHUB_EVENT_NAME=event)
            self.assertEqual(calls, "", event)
        for fork in ["thief/shop", ""]:
            _, calls, result, comment = self.action(FROM=fork)
            self.assertIn("kermanich check", calls)
            self.assertFalse("login" in calls or "plan" in calls or "gh " in calls or comment, calls)
            self.assertIn("result=checked", result)
        # Names only where few people read, also if GitHub did not say.
        for private in ["false", ""]:
            self.assertEqual(self.action(PRIVATE=private)[1].count("--counts"), 2)
        self.assertNotIn("--counts", self.action(PRIVATE="false", NAMES="always")[1])

    def gitlab(self, job, code=2, ok=True, server="kj1.x", **env):
        """Runs a job of the file for GitLab: its lines go one after the other to one shell, as a runner does it."""
        text = open(f"{HERE}/get/gitlab/v0.yml").read().split("\n---\n")[1]
        for k, v in dict(version="0.3.1", targets="targets/*", installation="prod", server=server, rule="shop", stage="test", image="x").items():
            text = text.replace(f"$[[ inputs.{k} ]]", v)
        jobs = {m[1]: m[2] for m in re.finditer(r"^([.\w-]+):\n((?:(?:  .*)?\n)+)", text + "\n", re.M)}
        lines = lambda j, w: re.findall(r"^    - (.*)$", re.search(rf"^  {w}:\n((?:    .*\n)+)", jobs[j], re.M)[1], re.M)
        a, w = tempfile.mkdtemp(dir=self.t), tempfile.mkdtemp(dir=self.t)
        write(f"{a}/fake", f"""#!/bin/sh
echo "kermanich $*" >> {a}/calls
case $1 in plan) exit {code};; esac
[ "$1 $2" != "ci login" ] || echo "$KERMANICH_REMOTE" > {a}/remote
""", 0o755)
        write(f"{a}/bin/curl", f"""#!/bin/sh
while [ "$1" != -o ]; do shift; done; echo 'echo "install $*" >> {a}/calls; cp {a}/fake "$2/kermanich"' > "$2"
""", 0o755)
        write(f"{w}/targets/one/target.yaml", "target: x")
        base = dict(KERMANICH_VERSION="0.3.1", KERMANICH_TARGETS="targets/*", KERMANICH_SERVER=server, KERMANICH_RULE="shop",
            CI_PROJECT_VISIBILITY="private", PATH=f"{a}/bin:" + os.environ["PATH"])
        run("bash", "-eo", "pipefail", "-c", "\n".join(lines(".kermanich", "before_script") + lines(job, "script")), ok=ok, env=base | env, cwd=w)
        read = lambda n: open(f"{a}/{n}").read() if os.path.exists(f"{a}/{n}") else ""
        if read("remote"):
            self.assertFalse(os.path.exists(read("remote").strip()), "the key of the job is still there")
        return read("calls"), jobs[job]

    def test_gitlab(self):
        calls, job = self.gitlab("kermanich-plan")
        self.assertIn("--version 0.3.1", calls)
        self.assertLess(calls.index("ci login"), calls.index("plan targets/one"))
        self.assertNotIn("--counts", calls)
        self.assertIn("$CI_MERGE_REQUEST_SOURCE_PROJECT_ID == $CI_PROJECT_ID", job)
        for seen in ["public", "internal", ""]:
            self.assertEqual(self.gitlab("kermanich-plan", CI_PROJECT_VISIBILITY=seen)[0].count("--counts"), 2, seen)
        for code, ok in [(0, True), (3, True), (1, False)]:
            self.gitlab("kermanich-plan", code=code, ok=ok)
        calls, _ = self.gitlab("kermanich-check")
        self.assertNotIn("login", calls)
        self.assertIn("check targets/one --format junit", calls)

    def test_what_goes_into_the_other_repositories(self):
        with tempfile.TemporaryDirectory() as d:
            keys = os.path.join(d, "keys"); open(keys, "w").write("main ssh-ed25519 AAAA\n")
            out = os.path.join(d, "out")
            subprocess.run([os.path.join(HERE, "repositories.sh"), out], check=True, stdout=subprocess.DEVNULL, env={**os.environ, "KEYS": keys})
            self.assertEqual(sorted(os.listdir(out)), ["action", "example", "get"])
            one, two = (open(os.path.join(out, r, "install.sh")).read() for r in ["get", "action"])
            self.assertEqual(one, two)
            self.assertIn("main ssh-ed25519 AAAA", one)
            self.assertNotIn("@KEYS@", one)
            # Without a key nobody could check anything, so there is no installer.
            r = subprocess.run([os.path.join(HERE, "installer.sh"), os.devnull], capture_output=True)
            self.assertNotEqual(r.returncode, 0)


if __name__ == "__main__":
    if MISSING:
        print(f"skipped: the test of the packages and of the apt repository. Missing: {', '.join(MISSING)}. On Debian and Ubuntu: sudo apt-get install apt-utils gnupg gpgv xz-utils", file=sys.stderr)
    unittest.main(warnings="ignore")
