#!/usr/bin/env python3
"""A proxy in front of the test server, for UI tests that need late or failing answers (#22, #23).

    python3 -I tests/apple/proxy.py --listen 18796 --upstream 18795

Passes everything on. `GET /__proxy` answers with counters and switches behaviour:

    artwork=hold|ok|fail   covers wait until released, pass, or answer 500
    only=<part of a path>  with artwork=: just these covers, the others pass
    release=ok|fail        let the held covers go, with the image or with 500; later ones too
    marks=fail|ok          changes to the watchlist and "seen elsewhere" answer 500

Covers are marked `no-store`, so every run loads them again. Binds to 127.0.0.1 only.
"""

import argparse
import http.client
import json
import re
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

ARTWORK = re.compile(r"^/api/v1/(titles|discover)/.*(artwork|photo)")
MARKS = re.compile(r"^/api/v1/(watchlist|history/manual)")


class State:
    def __init__(self):
        self.changed = threading.Condition()
        self.artwork = "ok"
        self.only = ""
        self.marks = "ok"
        self.requested = 0
        self.answered = 0
        self.refused = 0


STATE = State()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    upstream = 0

    def log_message(self, *_):
        pass

    def reply(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def refuse(self):
        self.reply(500, {"error": {"code": "internal", "message": "switched off by the test proxy"}})

    def control(self, query):
        with STATE.changed:
            if "artwork" in query:
                STATE.artwork = query["artwork"][0]
                STATE.only = query.get("only", [""])[0]
                STATE.requested = STATE.answered = 0
            if "release" in query:
                STATE.artwork = query["release"][0]
            if "marks" in query:
                STATE.marks = query["marks"][0]
            STATE.changed.notify_all()
            counters = {"requested": STATE.requested, "answered": STATE.answered, "refused": STATE.refused}
        self.reply(200, counters)

    def handle_any(self):
        url = urlsplit(self.path)
        if url.path == "/__proxy":
            return self.control(parse_qs(url.query))
        body = self.rfile.read(int(self.headers.get("content-length") or 0))
        cover = self.command == "GET" and ARTWORK.match(url.path) is not None
        if cover and STATE.only in url.path:
            with STATE.changed:
                STATE.requested += 1
                STATE.changed.wait_for(lambda: STATE.artwork != "hold", timeout=55)
                fail = STATE.artwork == "fail"
                STATE.answered += 1
            if fail:
                return self.refuse()
        if self.command != "GET" and MARKS.match(url.path) and STATE.marks == "fail":
            STATE.refused += 1
            return self.refuse()

        headers = {k: v for k, v in self.headers.items() if k.lower() not in ("host", "connection")}
        headers["host"] = f"127.0.0.1:{self.upstream}"
        server = http.client.HTTPConnection("127.0.0.1", self.upstream, timeout=120)
        try:
            server.request(self.command, self.path, body=body or None, headers=headers)
            answer = server.getresponse()
            self.send_response(answer.status)
            length = answer.getheader("content-length")
            for name, value in answer.getheaders():
                skip = ("transfer-encoding", "connection", "date", "server")
                if name.lower() in skip or (cover and name.lower() == "cache-control"):
                    continue
                self.send_header(name, value)
            if cover:
                self.send_header("cache-control", "no-store")
            bodyless = self.command == "HEAD" or answer.status in (204, 304)
            if length is None and not bodyless:
                self.send_header("connection", "close")
                self.close_connection = True
            self.end_headers()
            while not bodyless and (chunk := answer.read1(65536)):
                self.wfile.write(chunk)
                self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            self.close_connection = True
        finally:
            server.close()

    do_GET = do_HEAD = do_POST = do_PUT = do_PATCH = do_DELETE = handle_any


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--listen", type=int, required=True)
    p.add_argument("--upstream", type=int, required=True)
    a = p.parse_args()
    Handler.upstream = a.upstream
    ThreadingHTTPServer.daemon_threads = True
    ThreadingHTTPServer(("127.0.0.1", a.listen), Handler).serve_forever()


if __name__ == "__main__":
    main()
