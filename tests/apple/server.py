#!/usr/bin/env python3
"""A real `symmedia serve` for the Swift tests (M3): fresh data dir, the test library from
`make_library.py`, an owner, a guest invitation and a pairing code. Used by
`record_fixtures.py` and `make apple-integration`.

    python3 -I tests/apple/server.py --bin target/debug/symmedia --library DIR --port 18730 \
        --state state.json [--hold]

Writes `state.json` with the base URL, the owner password, a fresh pairing code and an
invitation token (test values only), then keeps the server running with `--hold` until killed.
Metadata comes from Wikidata (network), as in production.
"""

import argparse
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

OWNER = {"name": "Daniel", "password": "m3-swift-test", "language": "de", "country": "DE",
         "audio_languages": ["ger", "eng"]}


class Api:
    def __init__(self, base):
        self.base, self.cookie = base, None

    def call(self, method, path, body=None, token=None, headers=None):
        headers = {"content-type": "application/json", "host": self.base.split("//")[1], **(headers or {})}
        if token:
            headers["authorization"] = "Bearer " + token
        elif self.cookie:
            headers["cookie"] = self.cookie
        req = urllib.request.Request(self.base + path, method=method, headers=headers,
                                     data=None if body is None else json.dumps(body).encode())
        try:
            with urllib.request.urlopen(req, timeout=60) as resp:
                c = resp.headers.get("set-cookie")
                if c and not token:
                    self.cookie = c.split(";")[0]
                raw = resp.read()
                return resp.status, json.loads(raw) if raw else None
        except urllib.error.HTTPError as e:
            raw = e.read()
            return e.code, json.loads(raw) if raw else None


    def upload(self, path, data, content_type, token):
        """A file as the raw request body (POST /api/v1/books, D91)."""
        req = urllib.request.Request(self.base + path, method="POST", data=data, headers={
            "content-type": content_type, "authorization": "Bearer " + token, "host": self.base.split("//")[1]})
        try:
            with urllib.request.urlopen(req, timeout=120) as resp:
                raw = resp.read()
                return resp.status, json.loads(raw) if raw else None
        except urllib.error.HTTPError as e:
            raw = e.read()
            return e.code, json.loads(raw) if raw else None


def start(binary, data, port, log, bonjour=False):
    bind = ["--bind", f"0.0.0.0:{port}"] if bonjour else ["--bind", f"127.0.0.1:{port}", "--no-mdns"]
    # Own media root: the default (~/Symaira Media, D76) would land in the home folder.
    media = ["--media-root", os.path.join(data, "media")]
    proc = subprocess.Popen([binary, "serve", "--data-dir", data, *bind, *media],
                            stdout=log, stderr=subprocess.STDOUT,
                            env={**os.environ, "SYMMEDIA_LOG_LEVEL": "info"})
    for _ in range(100):
        try:
            urllib.request.urlopen(f"http://127.0.0.1:{port}/api/v1/health", timeout=1)
            return proc
        except OSError:
            time.sleep(0.1)
    proc.kill()
    raise SystemExit("server did not start")


def prepare(api, library, min_titles=4):
    assert api.call("POST", "/api/v1/setup/owner", OWNER)[0] == 201
    # `Serien` is optional: the S1 files (phase 4 acceptance) include two episodes.
    # Setup already made the media-folder libraries (D76); the test ones get their own names.
    books = 0
    for name, kind in (("Filme", "movie"), ("Serien", "series"), ("Bücher", "book"), ("Hörbücher", "audiobook")):
        path = os.path.join(library, name)
        if not os.path.isdir(path):
            continue
        status, lib = api.call("POST", "/api/v1/libraries", {
            "name": f"Test-{name}", "kind": kind, "path": path,
            "required_languages": [], "preferred_languages": ["ger", "eng"]})
        assert status == 201, lib
        lib_id = lib.get("id") or lib.get("library", {}).get("id")
        assert api.call("POST", f"/api/v1/libraries/{lib_id}/scan")[0] in (200, 202), "scan"
        books += kind == "book"
    # E-book and audiobook of one work are one title (D64).
    min_titles += books
    # Wait for the scan and the Wikidata matches.
    titles = None
    for _ in range(240):
        _, titles = api.call("GET", "/api/v1/titles")
        if titles and len(titles.get("titles", [])) >= min_titles:
            break
        time.sleep(0.5)
    else:
        raise SystemExit(f"library not matched: {titles}")
    _, code = api.call("POST", "/api/v1/me/pairing-codes")
    _, invite = api.call("POST", "/api/v1/invitations", {"template": "watch_and_request", "note": "Swift-Test"})
    return {"pairing_code": code["code"], "invitation": invite["token"]}


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--bin", required=True)
    p.add_argument("--library", required=True)
    p.add_argument("--port", type=int, default=18730)
    p.add_argument("--state", required=True)
    p.add_argument("--hold", action="store_true")
    p.add_argument("--min-titles", type=int, default=4, help="matched titles to wait for")
    p.add_argument("--bonjour", action="store_true", help="listen on 0.0.0.0 and announce _symmedia._tcp")
    a = p.parse_args()
    data = tempfile.mkdtemp(prefix="symmedia-apple-")
    log = open(os.path.join(data, "server.log"), "w")
    proc = start(a.bin, data, a.port, log, a.bonjour)
    base = f"http://127.0.0.1:{a.port}"
    try:
        api = Api(base)
        state = prepare(api, a.library, a.min_titles)
        if a.bonjour:
            # A unique instance name per run: mDNS caches keep the previous run's record of the
            # same name for up to two minutes, and a lookup by name could pick the stale one.
            name = f"Symaira Test {os.getpid()}"
            assert api.call("PATCH", "/api/v1/settings", {"server_name": name})[0] == 204
            proc.terminate()
            proc.wait(10)
            proc = start(a.bin, data, a.port, log, a.bonjour)
            state["name"] = name
        state.update({"base": base, "owner": OWNER["name"], "password": OWNER["password"], "data_dir": data})
        json.dump(state, open(a.state, "w"), indent=1)
        print(json.dumps({"base": base, "data_dir": data}))
        sys.stdout.flush()
        if a.hold:
            stop = []
            signal.signal(signal.SIGTERM, lambda *_: stop.append(True))
            while proc.poll() is None and not stop:
                time.sleep(0.2)
    finally:
        proc.terminate()
        proc.wait(10)


if __name__ == "__main__":
    main()
