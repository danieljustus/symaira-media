"""Hands an uploaded build to a TestFlight group (called by testflight.sh --upload).

The group "Intern" was created without access to all builds, and App Store Connect does not let
that change later (409 on PATCH), so every build has to be added. This waits until Apple has
processed the build, sets What to Test, adds it to the group and reads both back. A build for an
external group is also submitted for beta review; Apple decides later.

    python testflight-assign.py BUNDLE_ID PLATFORM VERSION

PLATFORM is IOS, MAC_OS or TV_OS. The API key comes from ASC_KEY_PATH, ASC_KEY_ID and
ASC_ISSUER_ID; WHAT_TO_TEST (German) and WHAT_TO_TEST_EN are optional, TESTFLIGHT_GROUP defaults
to "Intern". Needs pyjwt and cryptography (testflight.sh runs it through uv).
"""

import json
import os
import pathlib
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

import jwt

API = "https://api.appstoreconnect.apple.com"
KEY = pathlib.Path(os.environ["ASC_KEY_PATH"]).read_text()


def token():
    now = int(time.time())
    claims = {"iss": os.environ["ASC_ISSUER_ID"], "iat": now, "exp": now + 600, "aud": "appstoreconnect-v1"}
    return jwt.encode(claims, KEY, algorithm="ES256", headers={"kid": os.environ["ASC_KEY_ID"]})


def call(method, path, body=None):
    req = urllib.request.Request(
        API + path,
        method=method,
        data=json.dumps(body).encode() if body else None,
        headers={"Authorization": "Bearer " + token(), "Content-Type": "application/json"},
    )
    try:
        with urllib.request.urlopen(req) as r:
            data = r.read()
            return r.status, json.loads(data) if data else {}
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")


def get(path):
    status, data = call("GET", path)
    if status != 200:
        sys.exit(f"GET {path.split('?')[0]}: {status} {data.get('errors')}")
    return data


def main():
    bundle_id, platform, version = sys.argv[1:4]
    group_name = os.environ.get("TESTFLIGHT_GROUP", "Intern")
    q = urllib.parse.quote
    app = get(f"/v1/apps?filter[bundleId]={q(bundle_id)}")["data"][0]["id"]
    groups = get(f"/v1/apps/{app}/betaGroups")["data"]
    group, internal = next(((g["id"], g["attributes"]["isInternalGroup"]) for g in groups if g["attributes"]["name"] == group_name), (None, None))
    if group is None:
        sys.exit(f"no TestFlight group {group_name!r}")

    # Apple needs a few minutes to show and process an upload; give it half an hour.
    build, state = None, None
    for _ in range(60):
        builds = get(f"/v1/builds?filter[app]={app}&filter[version]={q(version)}"
                     f"&filter[preReleaseVersion.platform]={platform}")["data"]
        if builds:
            build, state = builds[0]["id"], builds[0]["attributes"]["processingState"]
            if state != "PROCESSING":
                break
        time.sleep(30)
    print(f"testflight: {platform} build {version}: {state}")
    if state != "VALID":
        sys.exit(1)

    notes = {"de-DE": os.environ.get("WHAT_TO_TEST"), "en-US": os.environ.get("WHAT_TO_TEST_EN")}
    existing = {loc["attributes"]["locale"]: loc["id"] for loc in get(f"/v1/builds/{build}/betaBuildLocalizations")["data"]}
    for locale, text in notes.items():
        if not text:
            continue
        if locale in existing:
            status, _ = call("PATCH", f"/v1/betaBuildLocalizations/{existing[locale]}", {"data": {
                "type": "betaBuildLocalizations", "id": existing[locale], "attributes": {"whatsNew": text}}})
        else:
            status, _ = call("POST", "/v1/betaBuildLocalizations", {"data": {
                "type": "betaBuildLocalizations", "attributes": {"locale": locale, "whatsNew": text},
                "relationships": {"build": {"data": {"type": "builds", "id": build}}}}})
        if status not in (200, 201):
            sys.exit(f"what to test {locale}: {status}")

    # A build can be VALID before a group finds it (404 "no resource of type builds"); retry.
    # tvOS took longer than five minutes (build 25).
    status, data = 404, {}
    for _ in range(20):
        status, data = call("POST", f"/v1/betaGroups/{group}/relationships/builds", {"data": [{"type": "builds", "id": build}]})
        if status != 404:
            break
        time.sleep(30)
    if status != 204:
        sys.exit(f"add to {group_name}: {status} {data.get('errors')}")
    in_group = any(b["id"] == build for b in get(f"/v1/betaGroups/{group}/builds?limit=200")["data"])
    stored = {loc["attributes"]["locale"]: loc["attributes"]["whatsNew"] for loc in get(f"/v1/builds/{build}/betaBuildLocalizations")["data"]}
    notes_ok = all(stored.get(locale) == text for locale, text in notes.items() if text)
    print(f"testflight: {platform} build {version} in {group_name}: {in_group}, what to test stored: {notes_ok}")
    if not (in_group and notes_ok):
        sys.exit(1)
    if not internal:
        detail = f"/v1/builds/{build}/buildBetaDetail"
        if get(detail)["data"]["attributes"]["externalBuildState"] == "READY_FOR_BETA_SUBMISSION":
            status, data = call("POST", "/v1/betaAppReviewSubmissions", {"data": {
                "type": "betaAppReviewSubmissions", "relationships": {"build": {"data": {"type": "builds", "id": build}}}}})
            if status != 201:
                sys.exit(f"beta review: {status} {data.get('errors')}")
        print(f"testflight: {platform} build {version} external: {get(detail)['data']['attributes']['externalBuildState']}")


if __name__ == "__main__":
    main()
