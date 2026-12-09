#!/usr/bin/env python3
"""Records the JSON answers the app decodes from a real server (M3 phase 3) into
`apple/Tests/SymmediaKitTests/Fixtures/`. Tokens, codes and ids that change per run are
replaced by stable placeholders; everything else is the server's answer as it came.

    python3 -I tests/apple/record_fixtures.py --bin target/debug/symmedia --library DIR
"""

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import server  # noqa: E402

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../apple/Tests/SymmediaKitTests/Fixtures")
MAC = {"containers": ["mp4", "mov"], "video": ["h264", "hevc"], "audio": ["aac", "ac3", "eac3", "mp3"],
       "hls": True, "hdr": True}


def scrub(value, secrets):
    text = json.dumps(value, ensure_ascii=False, indent=1, sort_keys=True)
    for secret, placeholder in secrets.items():
        text = text.replace(secret, placeholder)
    return text + "\n"


def tiny_pdf():
    """One empty A6 page; enough for the server to take it as a PDF."""
    objects = [b"<< /Type /Catalog /Pages 2 0 R >>", b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
               b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 298 420] >>"]
    out, offsets = bytearray(b"%PDF-1.4\n"), []
    for number, body in enumerate(objects, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n" % number + body + b"\nendobj\n"
    xref = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    for offset in offsets:
        out += b"%010d 00000 n \n" % offset
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objects) + 1, xref)
    return bytes(out)


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--bin", required=True)
    p.add_argument("--library", required=True)
    a = p.parse_args()
    os.makedirs(OUT, exist_ok=True)
    state_file = os.path.join(tempfile.gettempdir(), "symmedia-fixtures-state.json")
    holder = subprocess.Popen([sys.executable, "-I", os.path.join(os.path.dirname(__file__), "server.py"),
                               "--bin", a.bin, "--library", a.library, "--port", "18731",
                               "--state", state_file, "--hold"], stdout=subprocess.PIPE, text=True)
    try:
        holder.stdout.readline()
        st = json.load(open(state_file))
        api = server.Api(st["base"])
        out = {}
        out["discovery"] = api.call("GET", "/api/v1/discovery")
        out["pair_error_code"] = api.call("POST", "/api/v1/auth/pair",
                                          {"device_name": "Mac", "platform": "macos", "code": "ZZZZ-ZZZZ"})
        status, paired = api.call("POST", "/api/v1/auth/pair",
                                  {"device_name": "Test-Mac", "platform": "macos", "code": st["pairing_code"]})
        assert status == 201, paired
        out["pair"] = (status, paired)
        token = paired["token"]
        out["me"] = api.call("GET", "/api/v1/me", token=token)
        out["profiles"] = api.call("GET", "/api/v1/profiles", token=token)
        out["titles"] = api.call("GET", "/api/v1/titles", token=token)
        titles = {t["name"]: t for t in out["titles"][1]["titles"]}
        bunny = titles["Big Buck Bunny"]["id"]
        sintel = titles["Sintel"]["id"]
        out["title_detail"] = api.call("GET", f"/api/v1/titles/{bunny}", token=token)
        out["titles_search"] = api.call("GET", "/api/v1/titles?q=sintel", token=token)
        file_id = out["title_detail"][1]["files"][0]["id"]
        sintel_file = api.call("GET", f"/api/v1/titles/{sintel}", token=token)[1]["files"][0]["id"]
        out["playback_hls"] = api.call("POST", "/api/v1/playback",
                                       {"file_id": file_id, "capabilities": MAC}, token=token)
        out["progress"] = api.call("PUT", "/api/v1/progress",
                                   {"file_id": file_id, "position": 21.5, "duration": 60.0}, token=token)
        out["playback_stop"] = api.call("DELETE", f"/api/v1/playback/{out['playback_hls'][1]['playback']}", token=token)
        out["playback_resume"] = api.call("POST", "/api/v1/playback",
                                          {"file_id": file_id, "capabilities": MAC, "audio_language": "eng"}, token=token)
        api.call("DELETE", f"/api/v1/playback/{out['playback_resume'][1]['playback']}", token=token)
        out["playback_direct"] = api.call("POST", "/api/v1/playback",
                                          {"file_id": sintel_file, "capabilities": MAC}, token=token)
        out["continue"] = api.call("GET", "/api/v1/continue", token=token)
        # History, stars, watchlist, tonight and provider imports (M4 phase 5).
        sintel_length = api.call("GET", f"/api/v1/titles/{sintel}", token=token)[1]["files"][0]["duration"]
        api.call("PUT", "/api/v1/progress",
                 {"file_id": sintel_file, "position": sintel_length, "duration": sintel_length}, token=token)
        out["stars_put"] = api.call("PUT", f"/api/v1/titles/{bunny}/stars", {"stars": 4}, token=token)
        out["watchlist_put"] = api.call("PUT", f"/api/v1/watchlist/{titles['Tears of Steel']['id']}", token=token)
        out["title_detail_marked"] = api.call("GET", f"/api/v1/titles/{bunny}", token=token)
        out["history_import"] = api.call("POST", "/api/v1/history/imports", {
            "provider": "netflix", "account_key": "fixture-account", "account_label": "Fixture",
            "entries": [
                {"title": "Elephants Dream", "kind": "movie", "watched_at": 1_760_000_000},
                {"title": "Ein Film, den es nicht gibt", "kind": "movie", "watched_at": 1_760_100_000},
                {"title": "Eine Serie, die es nicht gibt", "kind": "episode", "season": 1, "episode": 1,
                 "watched_at": 1_760_200_000},
                {"title": "Eine Serie, die es nicht gibt", "kind": "episode", "season": 1, "episode": 2,
                 "watched_at": 1_760_300_000},
            ]}, token=token)
        out["history_manual"] = api.call("POST", "/api/v1/history/manual",
                                         {"title_id": titles["Big Buck Bunny"]["id"], "watched_at": 1_750_000_000},
                                         token=token)
        out["history"] = api.call("GET", "/api/v1/history", token=token)
        out["watchlist"] = api.call("GET", "/api/v1/watchlist", token=token)
        out["tonight"] = api.call("GET", "/api/v1/tonight", token=token)
        out["history_unmatched"] = api.call("GET", "/api/v1/history/unmatched", token=token)
        film = next(g for g in out["history_unmatched"][1]["groups"] if g["kind"] == "movie")
        out["history_ignore"] = api.call("POST", f"/api/v1/history/unmatched/{film['key']}/match",
                                         {"ignore": True}, token=token)
        out["discover"] = api.call("GET", "/api/v1/discover?q=Cosmos%20Laundromat", token=token)
        hit = next((h for h in out["discover"][1]["results"] if h.get("wikidata_id")), None)
        out["wanted_post"] = api.call("POST", "/api/v1/wanted",
                                      {"kind": "movie", "wikidata_id": hit["wikidata_id"], "note": "Swift-Test"},
                                      token=token)
        out["wanted"] = api.call("GET", "/api/v1/wanted", token=token)
        out["requests"] = api.call("GET", "/api/v1/requests", token=token)
        # Books and audiobooks (Stufe 2): one work with both formats, reading and an offer.
        out["libraries_device"] = api.call("GET", "/api/v1/libraries", token=token)
        out["titles_books"] = api.call("GET", "/api/v1/titles?kind=book", token=token)
        work = out["titles_books"][1]["titles"][0]["id"]
        out["book_detail"] = api.call("GET", f"/api/v1/titles/{work}", token=token)
        formats = {f["format"]: f for f in out["book_detail"][1]["formats"]}
        epub, m4b = formats["ebook"]["files"][0], formats["audiobook"]["files"][0]
        out["book_open_epub"] = api.call("POST", f"/api/v1/files/{epub}/open", token=token)
        out["book_open_audio"] = api.call("POST", f"/api/v1/files/{m4b}/open", token=token)
        out["reading_put"] = api.call("PUT", f"/api/v1/titles/{work}/reading", {
            "file_id": epub, "locator": {"spine": 1, "fraction": 0.5}, "chapter": 2, "fraction": 0.375}, token=token)
        out["reading"] = api.call("GET", f"/api/v1/titles/{work}/reading", token=token)
        out["continue_books"] = api.call("GET", "/api/v1/continue", token=token)
        # Highlights, notes and bookmarks (D91): a highlight, an older version from another device
        # that loses, a bookmark that is deleted again (tombstone), then the list.
        note_id, mark_id = "0f8f2b8e-6a51-4c3b-9b39-2f1e0c9d7a11", "6c1d3f4a-2b5e-4f60-8a7b-9c0d1e2f3a4b"
        highlight = {"file_id": epub, "kind": "highlight", "locator": {"spine": 1, "start": 10, "end": 42},
                     "quote": "Als Gregor Samsa eines Morgens", "note": "Fixture-Notiz", "color": "green",
                     "chapter": 1, "created_at": 1_764_590_000_000, "updated_at": 1_764_590_000_500}
        out["annotation_put"] = api.call("PUT", f"/api/v1/titles/{work}/annotations/{note_id}", highlight, token=token)
        out["annotation_put_older"] = api.call("PUT", f"/api/v1/titles/{work}/annotations/{note_id}",
                                               {**highlight, "note": "verliert", "updated_at": 1_764_590_000_100}, token=token)
        bookmark = {"file_id": epub, "kind": "bookmark", "locator": {"spine": 2, "offset": 0}, "quote": "II",
                    "created_at": 1_764_590_001_000, "updated_at": 1_764_590_001_000}
        api.call("PUT", f"/api/v1/titles/{work}/annotations/{mark_id}", bookmark, token=token)
        api.call("PUT", f"/api/v1/titles/{work}/annotations/{mark_id}",
                 {**bookmark, "deleted": True, "updated_at": 1_764_590_002_000}, token=token)
        out["annotations"] = api.call("GET", f"/api/v1/titles/{work}/annotations", token=token)
        # Adding books from a file (D91): the library's own EPUB again is recognised, a new PDF
        # becomes a work of its own.
        epub_path = os.path.join(a.library, "Bücher/Franz Kafka/Die Verwandlung/Die Verwandlung.epub")
        out["book_upload_existing"] = api.upload("/api/v1/books?name=Die%20Verwandlung.epub",
                                                 open(epub_path, "rb").read(), "application/epub+zip", token)
        out["book_upload_pdf"] = api.upload("/api/v1/books?name=Fixture%20Notizen.pdf", tiny_pdf(), "application/pdf", token)
        out["book_upload_rejected"] = api.upload("/api/v1/books?name=kaputt.pdf", b"no pdf", "application/pdf", token)
        # Book wishes (Stufe 2 phase 6): works with the state per format, a wish for one format.
        out["discover_books"] = api.call("GET", "/api/v1/discover?kind=book&q=Die%20Verwandlung", token=token)
        free = next(h for h in out["discover_books"][1]["results"]
                    if h.get("title_id") is None and any(f["status"] is None for f in h.get("formats", [])))
        out["wanted_book_post"] = api.call("POST", "/api/v1/wanted",
                                           {"kind": "book", "wikidata_id": free["wikidata_id"], "format": "ebook"},
                                           token=token)
        out["device_not_allowed"] = api.call("GET", "/api/v1/settings", token=token)
        # Sign-in by QR code (M5): request, waiting, approval in a web session, pick-up once.
        out["device_request"] = api.call("POST", "/api/v1/auth/device-requests",
                                         {"device_name": "Wohnzimmer", "platform": "tvos"})
        tv = out["device_request"][1]
        poll = f"/api/v1/auth/device-requests/{tv['id']}"
        out["device_request_pending"] = api.call("GET", poll, headers={"x-device-secret": tv["secret"]})
        web = server.Api(st["base"])
        web.call("POST", "/api/v1/auth/login", {"name": st["owner"], "password": st["password"]})
        out["device_request_approve"] = web.call("POST", "/api/v1/auth/device-requests/approve", {"code": tv["code"]})
        out["device_request_approved"] = api.call("GET", poll, headers={"x-device-secret": tv["secret"]})
        out["device_request_gone"] = api.call("GET", poll, headers={"x-device-secret": tv["secret"]})
        out["invitation"] = api.call("GET", f"/api/v1/invitations/{st['invitation']}")
        out["unauthenticated"] = api.call("GET", "/api/v1/me", token="smd_" + "0" * 64)
        secrets = {token: "smd_<device-token>", st["invitation"]: "<invitation-token>"}
        for key in ("playback_hls", "playback_direct", "playback_resume"):
            secrets[out[key][1]["playback"]] = f"<{key}-token>"
        for key in ("book_open_epub", "book_open_audio"):
            secrets[out[key][1]["token"]] = f"<{key}-token>"
        secrets[out["device_request"][1]["secret"]] = "<device-request-secret>"
        secrets[out["device_request_approved"][1]["token"]] = "smd_<tv-device-token>"
        for name, (status, body) in out.items():
            path = os.path.join(OUT, f"{name}.json")
            open(path, "w").write(scrub({"status": status, "body": body}, secrets))
        manifest = {"recorded_at": time.strftime("%Y-%m-%d"), "server": st["base"], "files": sorted(out)}
        open(os.path.join(OUT, "manifest.json"), "w").write(json.dumps(manifest, indent=1) + "\n")
        leftovers = [f for f in os.listdir(OUT) if re.search(r"smd_[0-9a-f]{8}", open(os.path.join(OUT, f)).read())]
        assert not leftovers, leftovers
        print(json.dumps({k: v[0] for k, v in out.items()}, indent=1))
    finally:
        holder.terminate()
        holder.wait(15)


if __name__ == "__main__":
    main()
