"""A registry with one image of one file: registry.py <program> <port>. Prints the image's digest
with `registry.py <program>`. Only for the end-to-end test."""
import gzip, hashlib, http.server, io, json, platform, sys, tarfile

program = open(sys.argv[1], "rb").read()
tar = io.BytesIO()
with tarfile.open(fileobj=tar, mode="w") as t:
    i = tarfile.TarInfo("web")
    i.size, i.mode = len(program), 0o755
    t.addfile(i, io.BytesIO(program))
layer = gzip.compress(tar.getvalue(), mtime=0)
digest = lambda b: "sha256:" + hashlib.sha256(b).hexdigest()
arch = {"aarch64": "arm64", "x86_64": "amd64"}[platform.machine()]
config = json.dumps({
    "architecture": arch, "os": "linux",
    "config": {"Entrypoint": ["/web"], "User": "10001:10001"},
    "rootfs": {"type": "layers", "diff_ids": [digest(tar.getvalue())]}}).encode()
TYPE = "application/vnd.oci.image."
manifest = json.dumps({
    "schemaVersion": 2, "mediaType": TYPE + "manifest.v1+json",
    "config": {"mediaType": TYPE + "config.v1+json", "digest": digest(config), "size": len(config)},
    "layers": [{"mediaType": TYPE + "layer.v1.tar+gzip", "digest": digest(layer), "size": len(layer)}]}).encode()
if len(sys.argv) < 3:
    print(digest(manifest))
    sys.exit()
parts = {digest(b): b for b in (config, layer, manifest)}


class Registry(http.server.BaseHTTPRequestHandler):
    def answer(self, body):
        found = self.path.rstrip("/") == "/v2" and b"{}" or parts.get(self.path.rsplit("/", 1)[-1])
        self.send_response(200 if found else 404)
        kind = TYPE + "manifest.v1+json" if "/manifests/" in self.path else "application/octet-stream"
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(found or b"")))
        if found in (config, layer, manifest):
            self.send_header("docker-content-digest", digest(found))
        self.end_headers()
        if body and found:
            self.wfile.write(found)

    def do_GET(self):
        self.answer(True)

    def do_HEAD(self):
        self.answer(False)


http.server.ThreadingHTTPServer(("127.0.0.1", int(sys.argv[2])), Registry).serve_forever()
