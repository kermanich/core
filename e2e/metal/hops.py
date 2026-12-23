# Runs on a machine whose proxy answers calls. Writes down what it does with each call, by the clock of this machine:
#   got <call> <port>            the request of a caller is here. <call> is its header `X-Call`
#   asks <call> <copy>           the proxy sent it to this copy
#   opens <port> <copy>          the proxy wants a new connection to a copy
#   opened <port> <copy>         the copy has answered that
#   hops.py <address that is called>
import re, socket, struct, sys, time
called, seen = sys.argv[1], {}
# Without the header of the card: a tunnel has none.
s = socket.socket(socket.AF_PACKET, socket.SOCK_DGRAM, socket.htons(3))
s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 8 << 20)
def note(at, *what):
    # A packet passes several cards of this machine.
    if at - seen.get(what, 0) < 5: return
    seen[what] = at
    print(f"{at:.4f}", *what, flush=True)
while True:
    b, _ = s.recvfrom(4096)
    at, head = time.time(), 4 * (b[0] & 15)
    if len(b) < head + 20 or b[0] >> 4 != 4 or b[9] != 6: continue
    src, dst = socket.inet_ntoa(b[12:16]), socket.inet_ntoa(b[16:20])
    a, to = struct.unpack("!HH", b[head:head + 4])
    flags, text = b[head + 13], b[head + 4 * (b[head + 12] >> 4):]
    m = re.search(rb"\r\nx-call: (\d+)", text, re.I) if text.startswith(b"GET /ready ") else None
    if m and dst == called: note(at, "got", int(m[1]), a)
    elif m: note(at, "asks", int(m[1]), f"{dst}:{to}")
    elif flags & 0x12 == 2 and dst != called: note(at, "opens", a, f"{dst}:{to}")
    elif flags & 0x12 == 0x12 and src != called: note(at, "opened", to, f"{src}:{a}")
