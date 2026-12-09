#!/usr/bin/env python3
"""Minimal NNTP server for the contract tests: serves the yEnc articles from make_fixtures.py.

Implements what SABnzbd and NZBGet use: CAPABILITIES, MODE READER, AUTHINFO, GROUP, ARTICLE,
BODY, HEAD, STAT, DATE, QUIT. A missing article answers 430, like a real server. With --user and
--password the account is checked (481 for a wrong one, 480 before login); --tls-cert/--tls-key
serve implicit TLS (port 563 style); --missing names articles this server pretends not to have,
so a second server can fill in (M2b).

    python3 -I nntpserver.py ARTICLES_DIR [--port 119] [--user U --password P]
        [--tls-cert C --tls-key K] [--missing ID,ID] [--delay SECONDS] [--log FILE]

--delay pauses before every article and --log appends each requested message id, so a test can
stop a download in the middle and count what was fetched again.
"""

import argparse
import os
import socketserver
import ssl
import time


class Handler(socketserver.StreamRequestHandler):
    def send(self, line):
        self.wfile.write(line.encode() + b"\r\n")

    def article(self, ref, part):
        msgid = ref.strip().strip("<>")
        server = self.server
        assert isinstance(server, Server)
        path = os.path.join(server.articles, os.path.basename(msgid))
        if not msgid or not os.path.isfile(path) or os.path.basename(msgid) in server.missing:
            self.send("430 No such article")
            return
        raw = open(path, "rb").read()
        head, _, body = raw.partition(b"\r\n\r\n")
        if server.log:
            with open(server.log, "a") as f:
                f.write(msgid + "\n")
        time.sleep(server.delay)
        code = {"ARTICLE": 220, "HEAD": 221, "BODY": 222, "STAT": 223}[part]
        self.send(f"{code} 0 <{msgid}>")
        if part == "STAT":
            return
        payload = {"ARTICLE": raw, "HEAD": head, "BODY": body}[part]
        out = bytearray()
        for line in payload.split(b"\r\n"):
            out += (b"." + line if line.startswith(b".") else line) + b"\r\n"
        self.wfile.write(bytes(out) + b".\r\n")

    def handle(self):
        server = self.server
        assert isinstance(server, Server)
        self.send("200 symaira test news server ready")
        user, authed = None, server.user is None
        while True:
            line = self.rfile.readline()
            if not line:
                return
            parts = line.decode("latin-1").strip().split(" ", 1)
            cmd, arg = parts[0].upper(), (parts[1] if len(parts) > 1 else "")
            if cmd == "CAPABILITIES":
                self.send("101 Capability list:")
                for c in ("VERSION 2", "READER", "AUTHINFO USER", "."):
                    self.send(c)
            elif cmd == "MODE":
                self.send("200 reader mode")
            elif cmd == "AUTHINFO":
                kind, _, value = arg.partition(" ")
                if kind.upper() == "USER":
                    user = value
                    self.send("381 password required")
                elif server.user is None or (user == server.user and value == server.password):
                    authed = True
                    self.send("281 ok")
                else:
                    self.send("481 authentication failed")
            elif not authed and cmd not in ("QUIT",):
                self.send("480 authentication required")
            elif cmd == "GROUP":
                self.send(f"211 1 1 1 {arg}")
            elif cmd in ("ARTICLE", "HEAD", "BODY", "STAT"):
                self.article(arg, cmd)
            elif cmd == "DATE":
                self.send("111 " + time.strftime("%Y%m%d%H%M%S", time.gmtime()))
            elif cmd == "QUIT":
                self.send("205 bye")
                return
            else:
                self.send("500 unknown command")


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True
    # Clients open many connections at once (SABnzbd, NZBGet, the own engine); a backlog of 5
    # makes macOS reset the rest.
    request_queue_size = 128
    articles = ""
    user = None
    password = None
    missing = frozenset()
    tls = None
    delay = 0.0
    log = None

    def get_request(self):
        sock, addr = super().get_request()
        if self.tls is not None:
            # The handshake runs on first use, in the handler thread.
            sock = self.tls.wrap_socket(sock, server_side=True, do_handshake_on_connect=False)
        return sock, addr


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("articles")
    ap.add_argument("--port", type=int, default=119)
    ap.add_argument("--bind", default="0.0.0.0")
    ap.add_argument("--user")
    ap.add_argument("--password")
    ap.add_argument("--tls-cert")
    ap.add_argument("--tls-key")
    ap.add_argument("--missing", default="")
    ap.add_argument("--delay", type=float, default=0.0)
    ap.add_argument("--log")
    args = ap.parse_args()
    server = Server((args.bind, args.port), Handler)
    server.articles = args.articles
    server.user, server.password = args.user, args.password
    server.missing = frozenset(m.strip("<>") for m in args.missing.split(",") if m)
    server.delay, server.log = args.delay, args.log
    if args.tls_cert:
        server.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        server.tls.load_cert_chain(args.tls_cert, args.tls_key)
    print(f"nntp test server on {args.port}, {len(os.listdir(args.articles))} articles", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
