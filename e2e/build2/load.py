"""Requests at a steady rate through the edge: load.py <log> <CA file> <requests a second>.
One line per second: time, good, bad, and how often each version answered."""
import collections, http.client, socket, ssl, sys, threading, time

log, ca, rate = open(sys.argv[1], "a", buffering=1), sys.argv[2], int(sys.argv[3])
WORKERS = 20
lock, seen = threading.Lock(), collections.Counter()


class Edge(http.client.HTTPSConnection):
    def connect(self):
        s = socket.create_connection(("127.0.0.1", 443), 5)
        self.sock = self._context.wrap_socket(s, server_hostname="web.test")


def work(n):
    tls = ssl.create_default_context(cafile=ca)
    c, due = None, time.time() + n / rate
    while True:
        time.sleep(max(0, due - time.time()))
        # Who waits for a slow answer does not catch up afterwards.
        due = max(due + WORKERS / rate, time.time())
        try:
            c = c or Edge("web.test", timeout=5, context=tls)
            c.request("GET", "/")
            r = c.getresponse()
            text = r.read().decode().strip()
            key = "v" + text if r.status == 200 else f"bad:{r.status}"
        except Exception as e:
            key, c = "bad:" + type(e).__name__, None
        with lock:
            seen[key] += 1


for n in range(WORKERS):
    threading.Thread(target=work, args=(n,), daemon=True).start()
while True:
    time.sleep(1)
    with lock:
        now, seen = seen, collections.Counter()
    bad = sum(v for k, v in now.items() if k.startswith("bad"))
    print(int(time.time()), sum(now.values()) - bad, bad, *(f"{k}={v}" for k, v in sorted(now.items())), file=log)
