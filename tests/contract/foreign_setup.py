#!/usr/bin/env python3
"""Sets up Jellyfin and Emby for the foreign history contract tests (phase 7, R38). Idempotent.

Completes the startup wizard, adds the film library (NFO files carry the IMDb ids, so nothing is
fetched from the internet), adds a second user, marks films as watched and creates an API key.
Writes CONTRACT_ENV/foreign.json with the keys and the expected history.

    python3 -I foreign_setup.py CONTRACT_ENV
"""

import json
import os
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

SERVERS = {"jellyfin": "http://127.0.0.1:19296", "emby": "http://127.0.0.1:19297"}
ADMIN, PASSWORD = "symmedia", "contract-foreign"
AUTH = 'MediaBrowser Client="symmedia-contract", Device="contract", DeviceId="symmedia-contract", Version="1"'
# (user, IMDb id, played at): what the history must say afterwards.
WATCHED = [(ADMIN, "tt1254207", "2026-11-08T20:00:00Z"), ("Ida", "tt1727587", "2026-11-07T19:30:00Z")]


def call(base, method, path, body=None, token=None, query=None, ok=(200, 204)):
    url = base + path + ("?" + urllib.parse.urlencode(query) if query else "")
    auth = AUTH + (f', Token="{token}"' if token else "")
    # Jellyfin 12 reads `Authorization`, Emby `X-Emby-Authorization`.
    headers = {"Content-Type": "application/json", "Authorization": auth, "X-Emby-Authorization": auth}
    if token:
        headers["X-Emby-Token"] = token
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(url, data=data, method=method, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            raw = r.read()
            return json.loads(raw) if raw else None
    except urllib.error.HTTPError as e:
        if e.code in ok:
            return None
        raise RuntimeError(f"{method} {path}: HTTP {e.code} {e.read()[:300]!r}") from None


def wait(base):
    for _ in range(120):
        try:
            info = call(base, "GET", "/System/Info/Public")
            if info:
                return info
        except Exception:
            pass
        time.sleep(1)
    raise RuntimeError(f"{base} did not come up")


def wizard(base, info):
    if info.get("StartupWizardCompleted") is True:
        return
    try:
        call(base, "POST", "/Startup/Configuration",
             {"UICulture": "en-US", "MetadataCountryCode": "DE", "PreferredMetadataLanguage": "de"})
        call(base, "GET", "/Startup/User")
        call(base, "POST", "/Startup/User", {"Name": ADMIN, "Password": PASSWORD})
        call(base, "POST", "/Startup/RemoteAccess", {"EnableRemoteAccess": True, "EnableAutomaticPortMapping": False})
        call(base, "POST", "/Startup/Complete")
    except RuntimeError as e:
        # Emby reports no StartupWizardCompleted; a finished wizard answers 401/403/404 here.
        if not any(f"HTTP {c}" in str(e) for c in (401, 403, 404)):
            raise


def login(base):
    r = call(base, "POST", "/Users/AuthenticateByName", {"Username": ADMIN, "Pw": PASSWORD})
    return r["AccessToken"], r["User"]["Id"]


def movies(base, token, uid):
    r = call(base, "GET", f"/Users/{uid}/Items", token=token, query={
        "Recursive": "true", "IncludeItemTypes": "Movie", "Fields": "ProviderIds"})
    return r["Items"]


def setup(kind, base):
    info = wait(base)
    wizard(base, info)
    token, uid = login(base)
    folders = call(base, "GET", "/Library/VirtualFolders", token=token) or []
    if not any(f.get("Name") == "Filme" for f in folders):
        options = {"LibraryOptions": {"PathInfos": [{"Path": "/media"}], "EnableRealtimeMonitor": False,
                                      "MetadataSavers": [], "DisabledLocalMetadataReaders": [],
                                      "TypeOptions": [{"Type": "Movie", "MetadataFetchers": [], "ImageFetchers": []}]}}
        call(base, "POST", "/Library/VirtualFolders", options, token=token,
             query={"name": "Filme", "collectionType": "movies", "paths": "/media", "refreshLibrary": "true"})
    items = []
    for _ in range(120):
        items = [i for i in movies(base, token, uid) if (i.get("ProviderIds") or {}).get("Imdb")]
        if len(items) >= 3:
            break
        if _ % 20 == 19:
            call(base, "POST", "/Library/Refresh", token=token)
        time.sleep(1)
    by_imdb = {i["ProviderIds"]["Imdb"]: i["Id"] for i in items}
    if len(by_imdb) < 3:
        raise RuntimeError(f"{kind}: library scan found {len(by_imdb)} of 3 films with IMDb id")
    users = {u["Name"]: u["Id"] for u in call(base, "GET", "/Users", token=token)}
    if "Ida" not in users:
        users["Ida"] = call(base, "POST", "/Users/New", {"Name": "Ida"}, token=token)["Id"]
    for user, imdb, at in WATCHED:
        stamp = at.replace("-", "").replace(":", "").replace("T", "").rstrip("Z")
        # Jellyfin takes an ISO date, Emby yyyyMMddHHmmss.
        date = at if kind == "jellyfin" else stamp
        call(base, "POST", f"/Users/{users[user]}/PlayedItems/{by_imdb[imdb]}", token=token,
             query={"DatePlayed": date})
    keys = call(base, "GET", "/Auth/Keys", token=token) or {}
    key = next((k["AccessToken"] for k in keys.get("Items", []) if k.get("AppName") == "symmedia"), None)
    if key is None:
        call(base, "POST", "/Auth/Keys", token=token, query={"App": "symmedia"})
        keys = call(base, "GET", "/Auth/Keys", token=token) or {}
        key = next(k["AccessToken"] for k in keys.get("Items", []) if k.get("AppName") == "symmedia")
    return {"url": base, "api_key": key, "version": info.get("Version")}


def main():
    env = sys.argv[1]
    out = {kind: setup(kind, base) for kind, base in SERVERS.items()}
    out["watched"] = [{"user": u, "imdb": i, "at": a} for u, i, a in WATCHED]
    with open(os.path.join(env, "foreign.json"), "w") as f:
        json.dump(out, f, indent=1)
    print(json.dumps({k: v.get("version") for k, v in out.items() if k != "watched"}))


if __name__ == "__main__":
    main()
