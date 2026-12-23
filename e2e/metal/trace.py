# Runs in the network of the router (`router.sh trace`). Writes down when each thing was seen, by one clock:
#   bfd <from> <state> <its interval in ms>     a BFD packet of a machine
#   call <port>                                 the first packet of a call that passes
#   kernel <text>                               a way or a neighbour has changed
import json, socket, struct, subprocess, sys, threading, time
card, lock = sys.argv[1], threading.Lock()
def note(*what, at=None):
    with lock: print(f"{at or time.time():.4f}", *what, flush=True)
def kernel():
    p = subprocess.Popen(["ip", "-o", "monitor", "route", "neigh"], stdout=subprocess.PIPE, text=True)
    for l in p.stdout: note("kernel", l.strip())
threading.Thread(target=kernel, daemon=True).start()
s = socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(3))
s.bind((card, 0)); s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4 << 20)
seen = {}
while True:
    b, who = s.recvfrom(2048)
    if who[2] == socket.PACKET_OUTGOING: continue
    at, kind = time.time(), b[12:14]
    if kind == b"\x08\x00": proto, src, p = b[23], socket.inet_ntop(socket.AF_INET, b[26:30]), 14 + 4 * (b[14] & 15)
    elif kind == b"\x86\xdd": proto, src, p = b[20], socket.inet_ntop(socket.AF_INET6, b[22:38]), 54
    else: continue
    if len(b) < p + 8: continue
    a, to = struct.unpack("!HH", b[p:p + 4])
    if proto == 17 and to == 3784 and len(b) >= p + 32:
        state = ["admin", "down", "init", "up"][b[p + 9] >> 6]
        note("bfd", src, state, struct.unpack("!I", b[p + 20:p + 24])[0] // 1000, at=at)
    elif proto == 6 and to == 80 and b[p + 13] & 0x12 == 2 and at - seen.get(a, 0) > 5:
        seen[a] = at; note("call", a, at=at)
