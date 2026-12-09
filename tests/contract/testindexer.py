#!/usr/bin/env python3
"""Newznab and Torznab test indexer for Symaira Media contract tests (M2a phase 4, R35).

Serves only self-made test releases (no real indexer, tracker or content). Answers `t=caps`,
`t=search`, `t=movie`, `t=tvsearch` and `t=get`, checks the API key, counts every call, and
after `--limit` searches answers HTTP 429 (or a Newznab limit error with `--newznab-limit`).
`GET /stats` returns the counters as JSON; `POST /reset` clears them.

    python3 -I testindexer.py --port 9117 --apikey test --limit 3
"""

import argparse
import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse
from xml.sax.saxutils import escape

DEFAULT_RELEASES = [
    {"title": "Big.Buck.Bunny.2008.German.DL.1080p.WEB.h264-SYMTEST", "imdb": "1254207", "cat": 2000, "size": 734003200},
    {"title": "Big.Buck.Bunny.2008.1080p.WEB.h264-SYMTEST", "imdb": "1254207", "cat": 2000, "size": 700000000},
    {"title": "Big.Buck.Bunny.2008.German.DL.2160p.WEB.AV1-SYMTEST", "imdb": "1254207", "cat": 2000, "size": 900000000},
    {"title": "Sintel.2010.German.DL.720p.WEB.h264-SYMTEST", "imdb": "1727587", "cat": 2000, "size": 400000000},
]

CAPS = """<?xml version="1.0" encoding="UTF-8"?>
<caps>
  <server version="1.0" title="Symaira test indexer"/>
  <limits max="100" default="100"/>
  <searching>
    <search available="yes" supportedParams="q"/>
    <tv-search available="yes" supportedParams="q,season,ep,tvmazeid"/>
    <movie-search available="yes" supportedParams="q,imdbid"/>
  </searching>
  <categories>
    <category id="2000" name="Movies"/>
    <category id="5000" name="TV"/>
  </categories>
</caps>"""


class State:
    def __init__(self, args, releases):
        self.args = args
        self.releases = releases
        self.lock = threading.Lock()
        self.counts = {"caps": 0, "search": 0, "get": 0, "rejected": 0}


def make_handler(state):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, format, *args):  # quiet; counters are the record
            pass

        def send(self, status, body, ctype="application/xml", headers=None):
            data = body if isinstance(body, bytes) else body.encode()
            self.send_response(status)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(data)))
            for k, v in (headers or {}).items():
                self.send_header(k, v)
            self.end_headers()
            self.wfile.write(data)

        def do_POST(self):
            if self.path == "/reset":
                with state.lock:
                    for k in state.counts:
                        state.counts[k] = 0
                self.send(200, "{}", "application/json")
            else:
                self.send(404, "")

        def do_GET(self):
            url = urlparse(self.path)
            if url.path == "/stats":
                with state.lock:
                    self.send(200, json.dumps(state.counts), "application/json")
                return
            if url.path != "/api":
                self.send(404, "")
                return
            q = {k: v[0] for k, v in parse_qs(url.query).items()}
            if q.get("apikey") != state.args.apikey:
                with state.lock:
                    state.counts["rejected"] += 1
                self.send(200, '<error code="100" description="Incorrect user credentials"/>')
                return
            t = q.get("t", "")
            if t == "caps":
                with state.lock:
                    state.counts["caps"] += 1
                self.send(200, CAPS)
                return
            if t == "get":
                with state.lock:
                    state.counts["get"] += 1
                guid = q.get("id", "")
                rel = next((r for r in state.releases if r["title"] == guid), None)
                if rel is None:
                    self.send(200, '<error code="300" description="No such item"/>')
                    return
                if state.args.torznab and rel.get("torrent_path"):
                    with open(rel["torrent_path"], "rb") as f:
                        self.send(200, f.read(), "application/x-bittorrent")
                elif not state.args.torznab and rel.get("nzb_path"):
                    with open(rel["nzb_path"], "rb") as f:
                        self.send(200, f.read(), "application/x-nzb")
                elif state.args.torznab:
                    # Bencoded stub when no real torrent is given.
                    name = rel["title"].encode()
                    body = b"d4:infod4:name%d:%s12:piece lengthi16384eee" % (len(name), name)
                    self.send(200, body, "application/x-bittorrent")
                else:
                    nzb = rel.get("nzb") or (
                        '<?xml version="1.0" encoding="UTF-8"?>\n'
                        '<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">'
                        f'<head><meta type="name">{escape(rel["title"])}</meta></head></nzb>'
                    )
                    self.send(200, nzb, "application/x-nzb")
                return
            if t not in ("search", "movie", "tvsearch"):
                self.send(200, '<error code="202" description="No such function"/>')
                return
            with state.lock:
                state.counts["search"] += 1
                n = state.counts["search"]
            if state.args.limit and n > state.args.limit:
                if state.args.newznab_limit:
                    self.send(200, '<error code="500" description="Request limit reached"/>')
                else:
                    self.send(429, "Too Many Requests", "text/plain", {"Retry-After": str(state.args.retry_after)})
                return
            hits = state.releases
            if q.get("imdbid"):
                hits = [r for r in hits if r.get("imdb") == q["imdbid"].lstrip("t")]
            elif q.get("tvmazeid"):
                hits = [r for r in hits if str(r.get("tvmaze")) == q["tvmazeid"]]
            elif q.get("q"):
                words = q["q"].lower().split()
                hits = [r for r in hits if all(w in r["title"].lower().replace(".", " ") for w in words)]
            ns = "torznab" if state.args.torznab else "newznab"
            base = f"http://{self.headers.get('Host')}/api"
            items = []
            mime = "application/x-bittorrent" if state.args.torznab else "application/x-nzb"
            for r in hits:
                link = f"{base}?t=get&amp;id={escape(r['title'])}&amp;apikey={state.args.apikey}"
                attrs = f'<{ns}:attr name="category" value="{r["cat"]}"/>'
                if r.get("imdb"):
                    attrs += f'<{ns}:attr name="imdb" value="{r["imdb"]}"/>'
                if r.get("tvmaze"):
                    attrs += f'<{ns}:attr name="tvmazeid" value="{r["tvmaze"]}"/>'
                if state.args.torznab:
                    attrs += f'<{ns}:attr name="seeders" value="5"/>'
                items.append(
                    f"<item><title>{escape(r['title'])}</title><guid>{escape(r['title'])}</guid>"
                    f"<link>{link}</link><size>{r['size']}</size>"
                    # Servarr apps refuse feeds without pubDate (phase 8 contract).
                    f"<pubDate>Sun, 01 Nov 2026 12:00:00 +0000</pubDate>"
                    f'<enclosure url="{link}" length="{r["size"]}" type="{mime}"/>{attrs}</item>'
                )
            body = (
                '<?xml version="1.0" encoding="UTF-8"?>\n'
                f'<rss version="2.0" xmlns:{ns}="http://www.newznab.com/DTD/2010/feeds/attributes/">'
                f"<channel><title>test</title>{''.join(items)}</channel></rss>"
            )
            self.send(200, body)

    return Handler


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--port", type=int, default=9117)
    p.add_argument("--bind", default="127.0.0.1")
    p.add_argument("--apikey", default="test")
    p.add_argument("--limit", type=int, default=0, help="searches before 429; 0 = unlimited")
    p.add_argument("--newznab-limit", action="store_true", help="answer error 500 instead of 429")
    p.add_argument("--retry-after", type=int, default=300)
    p.add_argument("--torznab", action="store_true")
    p.add_argument("--releases", help="JSON file with releases instead of the built-in list")
    args = p.parse_args()
    releases = DEFAULT_RELEASES
    if args.releases:
        with open(args.releases) as f:
            releases = json.load(f)
    server = ThreadingHTTPServer((args.bind, args.port), make_handler(State(args, releases)))
    print(f"test indexer on {args.bind}:{args.port}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
