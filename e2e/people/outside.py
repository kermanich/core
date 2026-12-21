#!/usr/bin/env python3
"""A receiver of webhooks (port 2580) and a mail server (port 2525) that write down what they get.
Every line of the file is: seconds, what, and the text."""
import http.server, socketserver, sys, threading, time

out = open(sys.argv[1], "a", buffering=1)
def note(what, text):
    out.write(f"{int(time.time())} {what} {text}\n")

class Hook(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        note("alive", self.path); self.done()
    def do_POST(self):
        note("hook", self.rfile.read(int(self.headers["Content-Length"])).decode()); self.done()
    def done(self):
        self.send_response(204); self.end_headers()
    def log_message(self, *a): pass

class Mail(socketserver.StreamRequestHandler):
    def handle(self):
        say = lambda t: self.wfile.write(t.encode() + b"\r\n")
        say("220 test")
        text = None
        for line in self.rfile:
            line = line.rstrip(b"\r\n").decode()
            if text is not None:
                if line == ".":
                    note("mail", " / ".join(text)); text = None; say("250 ok")
                else: text.append(line)
            elif line.upper() == "DATA": text = []; say("354 go on")
            elif line.upper() == "QUIT": return say("221 bye")
            else: say("250 ok")

socketserver.ThreadingTCPServer.allow_reuse_address = True
threading.Thread(target=socketserver.ThreadingTCPServer(("127.0.0.1", 2525), Mail).serve_forever, daemon=True).start()
http.server.ThreadingHTTPServer(("127.0.0.1", 2580), Hook).serve_forever()
