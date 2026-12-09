#!/usr/bin/env python3
"""Minimal EAPI server for the contract tests and the acceptance runs (D93).

Speaks the subset the direct-source client uses: health, login with cookies, search, book,
file link, download and profile. It serves one real book (the EPUB given on the command line),
so a grab has genuine bytes to validate. Nothing here belongs to a real service: the books,
the account and the domain are made up.

    python3 -I eapiserver.py BOOK.epub [--port 19312] [--user U --password P]
        [--quota N] [--used M] [--log FILE]

The endpoint `/test/` is this server's own switchboard for the two cases a real source shows
on purpose:

    POST /test/expire     drops every session (the client must sign in again)
    POST /test/bot-mask   answers the download with an HTML page instead of the file

Without `--user` every login is accepted. A wrong password answers `success: 0`.
"""

import argparse
import json
import os
import sys
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

BOOK = {
    "id": "4711",
    "hash": "abcdef0123456789",
    "title": "Die Verwandlung",
    "author": "Franz Kafka",
    "year": 1915,
    "publisher": "Kurt Wolff",
    "isbn": "9783150096765",
    "language": "german",
    "extension": "epub",
}


class State:
    def __init__(self, args):
        self.args = args
        self.data = open(args.book, "rb").read()
        self.name = os.path.basename(args.book)
        self.sessions = set()
        self.lock = threading.Lock()
        self.downloads = args.used
        self.bot_mask = False


def book_json():
    return dict(BOOK, filesize=0, dl=f"/eapi/book/{BOOK['id']}/{BOOK['hash']}/file")


class Server(ThreadingHTTPServer):
    state: "State"


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "symaira-test-eapi"

    def log_message(self, format, *args):  # noqa: A002 - stdlib signature
        if self.server.state.args.log:
            with open(self.server.state.args.log, "a") as f:
                f.write((format % args) + "\n")

    def send(self, code, body, headers=()):
        if isinstance(body, (dict, list)):
            body = json.dumps(body).encode()
            headers = [("Content-Type", "application/json")] + list(headers)
        self.send_response(code)
        for key, value in headers:
            self.send_header(key, value)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def fail(self, text, code=200):
        self.send(code, {"success": 0, "error": text})

    def session(self):
        raw = self.headers.get("Cookie", "")
        for part in raw.split(";"):
            key, _, value = part.strip().partition("=")
            if key == "remix_userkey":
                return value
        return None

    def signed_in(self):
        with self.server.state.lock:
            ok = self.session() in self.server.state.sessions
        if not ok:
            self.fail("Authorization failed")
        return ok

    def form(self):
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length).decode("utf-8", "replace") if length else ""
        return {k: v[0] for k, v in urllib.parse.parse_qs(raw).items()}

    def base(self):
        host = self.headers.get("Host") or f"127.0.0.1:{self.server.server_port}"
        return f"http://{host}"

    def do_POST(self):  # noqa: N802 - stdlib naming
        state = self.server.state
        path = urllib.parse.urlsplit(self.path).path
        # Always read the body: an unread one would be parsed as the next request line.
        form = self.form()
        if path == "/eapi/user/login":
            if state.args.user and (
                form.get("email") != state.args.user
                or form.get("password") != state.args.password
            ):
                return self.fail("Wrong email or password")
            token = f"{time.time_ns():x}"
            with state.lock:
                state.sessions.add(token)
            return self.send(
                200,
                {"success": 1, "user": {"id": 1, "remix_userkey": token}},
                [
                    ("Set-Cookie", f"remix_userid=1; Path=/"),
                    ("Set-Cookie", f"remix_userkey={token}; Path=/"),
                ],
            )
        if path == "/eapi/book/search":
            if not self.signed_in():
                return
            wanted = form.get("extensions[]", "")
            hits = [book_json()]
            if wanted and wanted != BOOK["extension"]:
                hits = []
            return self.send(200, {"success": 1, "books": hits,
                                   "pagination": {"current": 1, "total_pages": 1}})
        if path == "/test/expire":
            with state.lock:
                state.sessions.clear()
            return self.send(200, {"ok": True})
        if path == "/test/bot-mask":
            state.bot_mask = not state.bot_mask
            return self.send(200, {"bot_mask": state.bot_mask})
        self.fail("no such route", 404)

    def do_GET(self):  # noqa: N802 - stdlib naming
        state = self.server.state
        url = urllib.parse.urlsplit(self.path)
        path = url.path
        if path == "/eapi/info/domains":
            host = self.base().split("//")[-1].split(":")[0]
            return self.send(200, {"success": 1, "domains": [host]})
        if path == "/eapi/user/profile":
            if not self.signed_in():
                return
            with state.lock:
                used = state.downloads
            return self.send(200, {"success": 1, "user": {
                "id": 1, "downloads_today": used,
                "downloads_limit": state.args.quota}})
        parts = path.strip("/").split("/")
        known = len(parts) >= 4 and parts[:2] == ["eapi", "book"] and parts[2:4] == [
            BOOK["id"], BOOK["hash"]]
        if known:
            if not self.signed_in():
                return
            if len(parts) == 5 and parts[4] == "file":
                return self.send(200, {"success": 1, "file": {
                    "downloadLink": f"/get/{self.server.state.name}"}})
            return self.send(200, {"success": 1, "book": book_json()})
        if path.startswith("/get/"):
            if not self.signed_in():
                return
            if state.bot_mask:
                page = ("<!doctype html><html><body><h1>Checking your browser</h1>"
                        "<p>This page needs JavaScript.</p></body></html>").encode()
                return self.send(200, page, [("Content-Type", "text/html; charset=utf-8")])
            with state.lock:
                state.downloads += 1
            quoted = urllib.parse.quote(state.name)
            return self.send(200, state.data, [
                ("Content-Type", "application/epub+zip"),
                ("Content-Disposition",
                 f"attachment; filename=\"book.epub\"; filename*=UTF-8''{quoted}"),
            ])
        self.fail("no such route", 404)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("book", help="EPUB served as the one book")
    parser.add_argument("--port", type=int, default=19312)
    parser.add_argument("--user")
    parser.add_argument("--password", default="")
    parser.add_argument("--quota", type=int, default=10)
    parser.add_argument("--used", type=int, default=0)
    parser.add_argument("--log", help="append every request line to this file")
    args = parser.parse_args()
    server = Server(("127.0.0.1", args.port), Handler)
    server.state = State(args)
    print(f"eapi test server on http://127.0.0.1:{server.server_port}", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        sys.exit(0)


if __name__ == "__main__":
    main()
