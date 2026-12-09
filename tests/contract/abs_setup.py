#!/usr/bin/env python3
"""Sets up Audiobookshelf for the takeover contract tests (Stufe 2 phase 7, R27). Idempotent.

Creates the root user and a second user `ida`, a book library on /audiobooks (scanned), and
listening progress: root finished "Die Verwandlung" in two chapters (halfway, chapter II) and
Ida listened to the first track of "Das Urteil". Writes CONTRACT_ENV/abs.json with the URL, the
root user's API token and what the progress must say afterwards.

    python3 -I abs_setup.py CONTRACT_ENV
"""

import json
import os
import sys
import time
import urllib.error
import urllib.request

BASE = "http://127.0.0.1:19300"
ROOT, PASSWORD = "root", "contract-abs"
IDA = "ida"


def call(method, path, body=None, token=None, ok=(200,)):
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = "Bearer " + token
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(BASE + path, data=data, method=method, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            raw = r.read()
            return json.loads(raw) if raw[:1] in (b"{", b"[") else raw
    except urllib.error.HTTPError as e:
        if e.code in ok:
            return None
        raise RuntimeError(f"{method} {path}: HTTP {e.code} {e.read()[:300]!r}") from None


def wait():
    for _ in range(180):
        try:
            if call("GET", "/status").get("app") == "audiobookshelf":
                return
        except Exception:
            pass
        time.sleep(1)
    raise RuntimeError("Audiobookshelf did not come up")


def login(username):
    return call("POST", "/login", {"username": username, "password": PASSWORD})["user"]["token"]


def main():
    env = sys.argv[1]
    wait()
    # A second /init answers 500, so only the first run creates the root user.
    if not call("GET", "/status")["isInit"]:
        call("POST", "/init", {"newRoot": {"username": ROOT, "password": PASSWORD}})
    root = login(ROOT)
    libs = call("GET", "/api/libraries", token=root)["libraries"]
    if not libs:
        call("POST", "/api/libraries", {"name": "Hörbücher", "folders": [{"fullPath": "/audiobooks"}],
                                         "mediaType": "book", "provider": "audible"}, root)
        libs = call("GET", "/api/libraries", token=root)["libraries"]
    lib = libs[0]["id"]
    call("POST", f"/api/libraries/{lib}/scan?force=1", token=root)
    items = {}
    for _ in range(60):
        items = {i["media"]["metadata"]["title"]: i
                 for i in call("GET", f"/api/libraries/{lib}/items?limit=50", token=root)["results"]}
        if len(items) == 2:
            break
        time.sleep(1)
    else:
        raise RuntimeError(f"expected two items, got {sorted(items)}")
    users = {u["username"] for u in call("GET", "/api/users", token=root)["users"]}
    if IDA not in users:
        call("POST", "/api/users", {"username": IDA, "password": PASSWORD, "type": "user", "isActive": True,
                                    "permissions": {"download": False, "update": False, "delete": False, "upload": False,
                                                    "accessAllLibraries": True, "accessAllTags": True}}, root)
    verwandlung, urteil = items["Die Verwandlung"], items["Das Urteil"]
    # Every run starts from the same progress; ABS would otherwise treat a position within 10 s
    # of the end as finished on an update.
    call("PATCH", f"/api/libraries/{lib}", {"settings": {"markAsFinishedTimeRemaining": 0}}, root)
    for user in (root, login(IDA)):
        for old in call("GET", "/api/me", token=user)["mediaProgress"]:
            call("DELETE", f"/api/me/progress/{old['id']}", token=user)
    # 12 s audiobook with chapters at 0, 4 and 8 s: root stands at 5 s (chapter II) and finished
    # nothing; Ida finished "Das Urteil" (12 s over two tracks) and has an e-book position.
    call("PATCH", f"/api/me/progress/{verwandlung['id']}", {"currentTime": 5.0, "duration": 12.0, "progress": 5 / 12, "isFinished": False}, root)
    ida = login(IDA)
    call("PATCH", f"/api/me/progress/{urteil['id']}", {"currentTime": 12.0, "duration": 12.0, "progress": 1.0, "isFinished": True}, ida)
    call("PATCH", f"/api/me/progress/{verwandlung['id']}", {"ebookLocation": "epubcfi(/6/4!/4/2/1:0)", "ebookProgress": 0.5}, ida)
    out = {"url": BASE, "token": root, "library_id": lib, "folder": "/audiobooks",
           "items": {t: i["id"] for t, i in items.items()}}
    with open(os.path.join(env, "abs.json"), "w") as f:
        json.dump(out, f, indent=1)
    print("audiobookshelf ready")


if __name__ == "__main__":
    main()
