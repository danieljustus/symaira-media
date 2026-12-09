#!/usr/bin/env python3
"""Minimal BitTorrent HTTP tracker for the contract tests (own torrents only, R35).

Answers `/announce` with the compact peer list of an info hash (all peers but the asker).

    python3 -I tracker.py [--port 6969]
"""

import argparse
import socket
import struct
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote_to_bytes

PEERS = {}
LOCK = threading.Lock()


def bencode(d):
    out = b"d"
    for k in sorted(d):
        v = d[k]
        out += b"%d:%s" % (len(k), k)
        out += b"i%de" % v if isinstance(v, int) else b"%d:%s" % (len(v), v)
    return out + b"e"


class Handler(BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass

    def do_GET(self):
        path, _, query = self.path.partition("?")
        if path != "/announce":
            self.send_response(404)
            self.end_headers()
            return
        q = {}
        for pair in query.split("&"):
            k, _, v = pair.partition("=")
            q[k] = unquote_to_bytes(v)
        info_hash, port = q.get("info_hash", b""), int(q.get("port", b"0") or 0)
        ip = self.client_address[0]
        me = (ip, port)
        with LOCK:
            peers = PEERS.setdefault(info_hash, {})
            if q.get("event") == b"stopped":
                peers.pop(me, None)
            else:
                peers[me] = time.time()
            others = [p for p in peers if p != me]
        compact = b"".join(socket.inet_aton(h) + struct.pack(">H", p) for h, p in others)
        body = bencode({b"interval": 10, b"peers": compact})
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=6969)
    args = ap.parse_args()
    print(f"tracker on {args.port}", flush=True)
    ThreadingHTTPServer(("0.0.0.0", args.port), Handler).serve_forever()


if __name__ == "__main__":
    main()
