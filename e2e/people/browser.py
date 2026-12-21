#!/usr/bin/env python3
"""What a browser does at the console. browser.py <command> …, with the address of the console in CONSOLE.
in: signs in and prints the token, or `waits <code>`. ask <token> <question> <json>: status and answer.
live <token>: prints how many seconds it took until the console closed the stream."""
import base64, hashlib, json, os, secrets, socket, sys, time, urllib.error, urllib.parse, urllib.request

C = os.environ.get("CONSOLE", "http://localhost:7600")
def ask(what, body, token=""):
    r = urllib.request.Request(f"{C}/api/{what}", json.dumps(body).encode(),
        {"content-type": "application/json", "origin": C, "authorization": f"Bearer {token}"})
    try:
        with urllib.request.urlopen(r, timeout=60) as a: return a.status, json.load(a)
    except urllib.error.HTTPError as e: return e.code, json.load(e)
class Stay(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a): return None
def sign_in():
    word = secrets.token_hex(32)
    code, j = ask("signin-begin", {"proof": hashlib.sha256(word.encode()).hexdigest()})
    if code != 200: return print("no", j["code"], j["text"])
    try: urllib.request.build_opener(Stay).open(j["address"], timeout=20); sys.exit("no redirect")
    except urllib.error.HTTPError as e: to = e.headers["Location"]
    except urllib.error.URLError: return print("no Unreachable the provider")
    if not to.startswith(f"{C}/signin?"): sys.exit(f"sent to {to}")
    # The page is there, and tells nobody the address that it came with.
    with urllib.request.urlopen(to, timeout=20) as page: assert page.headers["Referrer-Policy"] == "no-referrer"
    q = {k: v[0] for k, v in urllib.parse.parse_qs(to.split("?")[1]).items()}
    code, j = ask("signin-finish", {"state": q["state"], "code": q["code"], "issuer": q["iss"], "proof": word})
    print(j["token"] if "token" in j else f"waits {j['waits']}" if "waits" in j else f"no {j['code']} {j['text']}")
def live(token):
    host = C.split("//")[1]; name, port = host.rsplit(":", 1)
    s = socket.create_connection((name, int(port))); s.settimeout(120)
    key = base64.b64encode(secrets.token_bytes(16)).decode()
    s.sendall(f"GET /ws/live HTTP/1.1\r\nHost: {host}\r\nOrigin: {C}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
        f"Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n\r\n".encode())
    data, mask = json.dumps({"token": token}).encode(), secrets.token_bytes(4)
    s.sendall(bytes([0x81, 0xFE]) + len(data).to_bytes(2, "big") + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data))
        if len(data) > 125 else bytes([0x81, 0x80 | len(data)]) + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))
    print("open", flush=True)
    while s.recv(65536): pass
    print(int(time.time()), flush=True)
if sys.argv[1] == "in": sign_in()
elif sys.argv[1] == "ask": print(*[json.dumps(x) if i else x for i, x in enumerate(ask(sys.argv[3], json.loads(sys.argv[4]), sys.argv[2]))])
else: live(sys.argv[2])
