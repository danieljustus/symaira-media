#!/usr/bin/env python3
"""Sets up Sonarr, Radarr and Prowlarr for the importer contract tests (phase 8, R07). Idempotent.

Radarr: two monitored films without file and one unmonitored, the own test indexer, SABnzbd.
Sonarr: one monitored series without files, the own test indexer, SABnzbd. Prowlarr: the own
Newznab and Torznab test indexers. Titles come from the apps' lookup (metadata only, no release).

    python3 -I arr_setup.py CONTRACT_ENV
"""

import json
import sys
import time
import urllib.error
import urllib.request

sys.path.insert(0, __file__.rsplit("/", 1)[0])
from prepare import ARR_KEYS, SAB_KEY  # noqa: E402

APPS = {"sonarr": ("http://127.0.0.1:19289", "v3"), "radarr": ("http://127.0.0.1:19278", "v3"),
        "prowlarr": ("http://127.0.0.1:19269", "v1")}


def call(app, method, path, body=None):
    base, version = APPS[app]
    req = urllib.request.Request(f"{base}/api/{version}{path}", method=method,
                                 data=None if body is None else json.dumps(body).encode(),
                                 headers={"X-Api-Key": ARR_KEYS[app], "Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            raw = r.read()
            return json.loads(raw) if raw else None
    except urllib.error.HTTPError as e:
        raise RuntimeError(f"{app} {method} {path}: HTTP {e.code} {e.read()[:400]!r}") from None


def wait(app):
    for _ in range(120):
        try:
            return call(app, "GET", "/system/status")
        except Exception:
            time.sleep(1)
    raise RuntimeError(f"{app} did not come up")


def fields(**kv):
    return [{"name": k, "value": v} for k, v in kv.items()]


def ensure(app, path, name, body):
    if not any(x.get("name") == name for x in call(app, "GET", path)):
        call(app, "POST", f"{path}?forceSave=true", body)


def servarr(app, root, category, add_titles):
    wait(app)
    if not any(r["path"] == root for r in call(app, "GET", "/rootfolder")):
        call(app, "POST", "/rootfolder", {"path": root})
    profile = call(app, "GET", "/qualityprofile")[0]["id"]
    ensure(app, "/indexer", "Testindexer", {
        "name": "Testindexer", "implementation": "Newznab", "configContract": "NewznabSettings",
        "protocol": "usenet", "enableRss": True, "enableAutomaticSearch": True, "enableInteractiveSearch": True,
        "priority": 25, "fields": fields(baseUrl="http://indexer:9117", apiPath="/api", apiKey="contract-newznab",
                                         categories=[2000, 5000])})
    ensure(app, "/downloadclient", "SABnzbd", {
        "name": "SABnzbd", "implementation": "Sabnzbd", "configContract": "SabnzbdSettings", "protocol": "usenet",
        "enable": True, "priority": 1, "fields": fields(host="sabnzbd", port=8080, useSsl=False, urlBase="",
                                                        apiKey=SAB_KEY, **{category: "symmedia"})})
    add_titles(profile)


def radarr_titles(profile):
    have = {m["tmdbId"] for m in call("radarr", "GET", "/movie")}
    # Sintel and Big Buck Bunny monitored, Elephants Dream not: only the first two are wishes.
    for tmdb, monitored in [(45745, True), (10378, True), (9761, False)]:
        if tmdb in have:
            continue
        movie = call("radarr", "GET", f"/movie/lookup/tmdb?tmdbId={tmdb}")
        movie.update({"qualityProfileId": profile, "rootFolderPath": "/movies", "monitored": monitored,
                      "addOptions": {"searchForMovie": False}})
        call("radarr", "POST", "/movie", movie)


def sonarr_titles(profile):
    if call("sonarr", "GET", "/series"):
        return
    show = call("sonarr", "GET", "/series/lookup?term=Pioneer%20One")[0]
    show.update({"qualityProfileId": profile, "rootFolderPath": "/tv", "monitored": True, "seasonFolder": True,
                 "addOptions": {"searchForMissingEpisodes": False, "monitor": "all"}})
    call("sonarr", "POST", "/series", show)


def prowlarr():
    wait("prowlarr")
    profile = call("prowlarr", "GET", "/appprofile")[0]["id"]
    for name, impl, url, key, protocol in [
        ("Testindexer", "Newznab", "http://indexer:9117", "contract-newznab", "usenet"),
        ("Testtracker", "Torznab", "http://torznab:9117", "contract-torznab", "torrent"),
    ]:
        ensure("prowlarr", "/indexer", name, {
            "name": name, "implementation": impl, "configContract": f"{impl}Settings", "protocol": protocol,
            "enable": True, "appProfileId": profile, "priority": 25, "redirect": protocol == "usenet",
            "fields": fields(baseUrl=url, apiPath="/api", apiKey=key)})


def main():
    servarr("radarr", "/movies", "movieCategory", radarr_titles)
    servarr("sonarr", "/tv", "tvCategory", sonarr_titles)
    prowlarr()
    out = {app: {"url": APPS[app][0], "api_key": ARR_KEYS[app]} for app in APPS}
    with open(f"{sys.argv[1]}/arr.json", "w") as f:
        json.dump(out, f, indent=1)
    print(json.dumps({app: wait(app)["version"] for app in APPS}))


if __name__ == "__main__":
    main()
