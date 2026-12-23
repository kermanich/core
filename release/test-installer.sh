#!/bin/bash
# Usage: test-installer.sh [<shell>…]
# The installer against a made-up release on a small web server of this machine, with keys made here. Changes nothing
# outside of its own temporary folder. Not so as root: then it installs into /usr/local/bin, as root does, so only on a
# machine that is thrown away. There, on Debian 13, `SERVER=1` also tries the way for servers.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); T=$(mktemp -d); T=$(cd "$T" && pwd -P)
trap 'is=$?; kill ${web:-} 2>/dev/null || true; rm -rf "$T"; exit $is' EXIT
W=$T/www; mkdir -p "$W"
# Where the installer writes: the program, and what it remembers.
P=$T/home/.local/bin/kermanich own=("$T/home/.local" "$T/home/.config")
if [ "$(id -u)" = 0 ]; then
    P=/usr/local/bin/kermanich own=("$P" /var/lib/kermanich-releases)
    for f in "${own[@]}" /usr/local/lib/kermanich; do [ ! -e "$f" ] || { echo "$f is here already, and this test would change it" >&2; exit 1; }; done
fi
for k in main spare thief; do ssh-keygen -q -t ed25519 -N '' -C '' -f "$T/$k"; done
for k in main spare; do echo "$k $(cut -d' ' -f1-2 "$T/$k.pub")"; done > "$T/keys"
"$HERE/installer.sh" "$T/keys" > "$T/install.sh"
sum() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }
sign() { rm -f "$1.sig"; ssh-keygen -q -Y sign -f "$T/$2" -n "$3" "$1" 2>/dev/null; }
case $(uname -s) in Darwin) os=macos;; *) os=linux;; esac
case $(uname -m) in x86_64) cpu=amd64;; *) cpu=arm64;; esac
release() { # version [key [version inside]]
    local n d=$W/v$1 in=${3:-$1}; mkdir -p "$d" "$T/p"
    printf '#!/bin/sh\ncase $1 in --version) echo kermanich %s ;; *) echo "started: $*" ;; esac\n' "$in" > "$T/p/kermanich"; chmod 755 "$T/p/kermanich"
    { printf 'kermanich release 1\nversion %s\nmade 2026-12-20\ncompiler rustc 1.100.1\ncommit core %040d\n' "$in" 7
      for n in kermanich-cli-$1-$os-$cpu.tar.gz kermanich-$1-linux-$cpu.tar.gz; do
          tar -czf "$d/$n" -C "$T/p" kermanich; echo "file $(sum "$d/$n") $(wc -c < "$d/$n" | tr -d ' ') $n"; done; } > "$d/release.txt"
    sign "$d/release.txt" "${2:-main}" release@kermanich
}
index() { # number key until lines…
    { printf 'kermanich index 1\nnumber %s\nmade 2026-12-20\nuntil %s\n' "$1" "$3"; shift 3; printf '%s\n' "$@"; } > "$W/index.txt"
}
cat > "$T/web.py" <<'P'
import http.server, os, sys
class H(http.server.SimpleHTTPRequestHandler):
    def do_GET(self):
        cut = os.path.exists(os.path.join(os.getcwd(), "cut")) and self.path.endswith(".tar.gz")
        if not cut: return super().do_GET()
        b = open(self.translate_path(self.path), "rb").read()
        self.send_response(200); self.send_header("content-length", str(len(b))); self.end_headers(); self.wfile.write(b[:len(b) // 2])
    def log_message(self, *a): pass
s = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H); print(s.server_port, flush=True); s.serve_forever()
P
(cd "$W" && exec python3 -I "$T/web.py" > "$T/port") & web=$!
for _ in $(seq 100); do [ -s "$T/port" ] && break; sleep 0.1; done
at=http://127.0.0.1:$(cat "$T/port") n=0 bad=0
try() { # name, code, words that must be there, options…
    local name=$1 code=$2 words=$3 is=0 out; shift 3; n=$((n + 1))
    out=$(HOME=$T/home KERMANICH_MIRROR=$at XDG_DATA_HOME='' KERMANICH_REMOTE='' env -u XDG_DATA_HOME -u KERMANICH_REMOTE "$SHELL_" "$T/install.sh" "$@" 2>&1 </dev/null) || is=$?
    if [ "$is" = "$code" ] && [[ "$out" == *"$words"* ]]; then echo "good  $name"; else bad=$((bad + 1)); printf 'BAD   %s: code %s\n%s\n' "$name" "$is" "$out"; fi
}
has() { n=$((n + 1)); if [ "$("$P" --version 2>/dev/null)" = "$1" ]; then echo "good  installed: ${1:-nothing}"; else bad=$((bad + 1)); echo "BAD   not installed: $1"; fi; }
[ $# -gt 0 ] || set -- sh
for SHELL_ in "$@"; do
    echo "== $SHELL_"; rm -rf "${own[@]}" "${T:?}/home" "${W:?}"/*; mkdir "$T/home"
    far=2999-01-01
    release 0.3.0; release 0.3.1; index 5 main $far "newest 0.3.1" "version 0.3.0" "version 0.3.1"; sign "$W/index.txt" main index@kermanich
    try "a plan changes nothing" 0 "Would get kermanich-cli-0.3.1" --plan; has ""; [ ! -e "${own[0]}" ] && [ ! -e "${own[1]}" ] || { bad=$((bad + 1)); echo "BAD   the plan wrote something"; }
    head -c $(($(wc -c < "$T/install.sh") - 12)) "$T/install.sh" > "$T/half"; n=$((n + 1))
    out=$(HOME=$T/home "$SHELL_" "$T/half" 2>&1) && [ -z "$out" ] && echo "good  a script that was cut off does nothing" || { bad=$((bad + 1)); echo "BAD   half a script: $out"; }
    touch "$W/cut"; try "a download that is cut off" 1 "cannot be downloaded"; has ""; rm "$W/cut"
    try "installs the newest" 0 "0.3.1"; has "kermanich 0.3.1"
    try "can be repeated" 0 "Installed:"; has "kermanich 0.3.1"
    try "goes back when asked" 0 "0.3.0" --version 0.3.0; has "kermanich 0.3.0"
    index 6 main $far "newest 0.3.1" "version 0.3.0" "version 0.3.1" "withdrawn 0.3.0 use 0.3.1 why it loses logs"; sign "$W/index.txt" main index@kermanich
    try "a release that was taken back" 1 "taken back: it loses logs" --version 0.3.0
    try "the newest again" 0 "0.3.1"; has "kermanich 0.3.1"
    index 4 main $far "newest 0.3.0"; sign "$W/index.txt" main index@kermanich
    try "an old list" 1 "somebody shows an old one"
    try "an old list, but the version is named" 0 "Nobody knows whether 0.3.1 was taken back" --version 0.3.1
    index 7 main 2026-01-01 "newest 0.3.1"; sign "$W/index.txt" main index@kermanich
    try "a list that has run out" 1 "was good until 2026-01-01"
    index 7 main $far "newest 0.3.0"; sign "$W/index.txt" main index@kermanich
    try "an old version as the newest" 1 "is newer than 0.3.0"; has "kermanich 0.3.1"
    index 7 main $far "newest 0.9.0"; sign "$W/index.txt" thief index@kermanich
    try "a list signed by a stranger" 1 "signature is wrong"
    try "a list signed by a stranger, version named" 0 "Nobody knows" --version 0.3.1
    index 7 main $far "newest 0.9.0"; sign "$W/index.txt" main release@kermanich
    try "a signature for something else" 1 "signature is wrong"
    index 7 main $far "newest 0.9.0" "version 0.9.0"; sign "$W/index.txt" main index@kermanich
    release 0.9.0 thief; try "a release signed by a stranger" 1 "signature is wrong"
    release 0.9.0 main 0.2.0; try "an old release under a new name" 1 "this is release 0.2.0, not 0.9.0"
    release 0.9.0; f=$W/v0.9.0/kermanich-cli-0.9.0-$os-$cpu.tar.gz
    printf x | dd of="$f" bs=1 seek=20 conv=notrunc 2>/dev/null; try "a changed program" 1 "is not the file that was signed"
    echo more >> "$f"; try "a longer program, not downloaded to its end" 1 "cannot be downloaded"
    try "a longer program in a folder" 1 "bytes instead of" --from "$W/v0.9.0"; has "kermanich 0.3.1"
    # The spare key ends the main one, and begins its numbers anew.
    index 1 spare $far "newest 0.9.1" "version 0.9.1" "ended $(ssh-keygen -l -f "$T/main.pub" | cut -d' ' -f2)"; sign "$W/index.txt" spare index@kermanich
    release 0.9.1; try "a release of a key that was ended" 1 "signature is wrong"
    release 0.9.1 spare; try "a release of the spare key" 0 "0.9.1"; has "kermanich 0.9.1"
    index 2 main $far "newest 0.9.1"; sign "$W/index.txt" main index@kermanich
    try "a list of the ended key" 1 "signature is wrong"
    rm -rf "$T/usb"; cp -R "$W/v0.9.1" "$T/usb"
    try "from a folder" 0 "Installed" --from "$T/usb"
    release 0.9.1 main; rm -rf "$T/usb"; cp -R "$W/v0.9.1" "$T/usb"
    try "from a folder, of an ended key" 1 "signature is wrong" --from "$T/usb"
    try "without a value" 1 "needs a value" --version
    try "nonsense" 1 "is no version" --version ../x
    echo changed >> "$P"; try "a program that is not ours stays" 1 "so it stays" --remove
    release 0.9.2 spare; try "installed again" 0 "0.9.2" --version 0.9.2
    try "plan of removing" 0 "Would delete" --remove --plan 2>/dev/null; has "kermanich 0.9.2"
    try "removed" 0 "Deleted" --remove; has ""
    try "removed twice" 1 "installed nothing here" --remove
    if [ -n "${SERVER:-}" ]; then
        release 0.9.3 spare; rm -rf /var/lib/kermanich-releases /var/cache/kermanich
        try "server, plan" 0 "setup --from /var/cache/kermanich/releases/v0.9.3 --installation prod" --plan --version 0.9.3 --server --installation prod
        [ ! -e /var/cache/kermanich ] || { bad=$((bad + 1)); echo "BAD   the plan wrote something"; }
        try "server" 0 "started: setup --from /var/cache/kermanich/releases/v0.9.3 --installation prod" --version 0.9.3 --server --installation prod
    fi
done
echo "$((n - bad)) of $n good"; [ "$bad" = 0 ]
