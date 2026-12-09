#!/usr/bin/env python3
"""Builds the self-made test content for the contract environment (R35: no real releases).

For every release: a short MKV made by ffmpeg (test pattern, sine tones, audio language tags),
yEnc articles for the NNTP test server, an NZB that lists them, and a .torrent for the tracker.
One release has a missing article (download must fail) and one lacks German audio although its
name claims it (import must reject it, phase 6). Two book releases (Stufe 2 phase 6) carry the
repository's own fixtures instead: the public domain EPUB and the self-made M4B of "Die
Verwandlung".

    python3 -I make_fixtures.py OUT_DIR [--tracker http://tracker:6969/announce]
"""

import argparse
import hashlib
import json
import os
import subprocess
import zlib
from xml.sax.saxutils import escape

GROUP = "alt.binaries.symaira.test"
LINE = 128
PART = 64 * 1024

RELEASES = [
    {"title": "Big.Buck.Bunny.2008.German.DL.1080p.WEB.h264-SYMTEST", "imdb": "1254207", "cat": 2000,
     "audio": ["ger", "eng"], "seconds": 12},
    {"title": "Sintel.2010.German.DL.720p.WEB.h264-SYMTEST", "imdb": "1727587", "cat": 2000,
     "audio": ["eng"], "seconds": 8},
    {"title": "Elephants.Dream.2006.German.DL.1080p.WEB.h264-SYMTEST", "imdb": "0807840", "cat": 2000,
     "audio": ["ger"], "seconds": 8, "missing_article": True},
    {"title": "Franz.Kafka.Die.Verwandlung.German.EPUB-SYMTEST", "cat": 7020,
     "source": "crates/symmedia/tests/fixtures/verwandlung.epub"},
    {"title": "Franz.Kafka.Die.Verwandlung.Hoerbuch.ungekuerzt.German.M4B-SYMTEST", "cat": 3030,
     "source": "crates/symmedia/tests/fixtures/verwandlung.m4b"},
]
REPLACEMENT_RELEASES = [
    {"title": "Big.Buck.Bunny.2008.German.DL.720p.WEB.h264-SYMTEST", "imdb": "1254207", "cat": 2000,
     "audio": ["ger", "eng"], "seconds": 2},
    # Deliberately mislabelled: the importer must reject it using the actual video dimensions.
    {"title": "Big.Buck.Bunny.2008.German.DL.2160p.WEB.h264-SYMTEST", "imdb": "1254207", "cat": 2000,
     "audio": ["ger", "eng"], "seconds": 2, "frame_size": "1280x720"},
]
REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def frame_size(title):
    """The resolution the name claims, so the import check (phase 6) sees what it was promised."""
    return "1920x1080" if ".1080p." in title else "1280x720"


def make_mkv(path, audio, seconds, size):
    args = ["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", f"testsrc2=size={size}:rate=25:duration={seconds}"]
    for i, _ in enumerate(audio):
        args += ["-f", "lavfi", "-i", f"sine=frequency={440 + 220 * i}:duration={seconds}"]
    args += ["-map", "0:v"]
    for i, _ in enumerate(audio):
        args += ["-map", f"{i + 1}:a"]
    args += ["-c:v", "libx264", "-preset", "veryfast", "-crf", "38", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "64k"]
    for i, lang in enumerate(audio):
        args += [f"-metadata:s:a:{i}", f"language={lang}"]
    args.append(path)
    subprocess.run(args, check=True)


def yenc_encode(data):
    out, line = bytearray(), 0
    for i, b in enumerate(data):
        c = (b + 42) % 256
        escape_it = c in (0, 10, 13, 61) or (line == 0 and c in (9, 32, 46)) or (
            line == LINE - 1 and c in (9, 32))
        if escape_it:
            out += bytes([61, (c + 64) % 256])
            line += 2
        else:
            out.append(c)
            line += 1
        if line >= LINE and i != len(data) - 1:
            out += b"\r\n"
            line = 0
    return bytes(out)


def bencode(v):
    if isinstance(v, int):
        return b"i%de" % v
    if isinstance(v, bytes):
        return b"%d:%s" % (len(v), v)
    if isinstance(v, str):
        return bencode(v.encode())
    if isinstance(v, list):
        return b"l" + b"".join(bencode(x) for x in v) + b"e"
    if isinstance(v, dict):
        return b"d" + b"".join(bencode(k) + bencode(v[k]) for k in sorted(v)) + b"e"
    raise TypeError(type(v))


def make_torrent(path, name, tracker):
    data = open(path, "rb").read()
    piece = 16384
    pieces = b"".join(hashlib.sha1(data[i:i + piece]).digest() for i in range(0, len(data), piece))
    info = {"name": name, "length": len(data), "piece length": piece, "pieces": pieces}
    torrent = {"announce": tracker, "info": info, "created by": "symaira-media contract tests"}
    return bencode(torrent), hashlib.sha1(bencode(info)).hexdigest()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("out")
    ap.add_argument("--tracker", default="http://tracker:6969/announce")
    ap.add_argument("--quality-replacement", action="store_true")
    args = ap.parse_args()
    media, articles, files = (os.path.join(args.out, d) for d in ("media", "articles", "files"))
    for d in (media, articles, files):
        os.makedirs(d, exist_ok=True)
    index = []
    for rel in RELEASES + (REPLACEMENT_RELEASES if args.quality_replacement else []):
        title = rel["title"]
        source = rel.get("source")
        ext = os.path.splitext(source)[1][1:] if source else "mkv"
        name = f"{title}.{ext}"
        mkv = os.path.join(media, name)
        if source:
            with open(os.path.join(REPO, source), "rb") as f:
                content = f.read()
            if not os.path.exists(mkv) or open(mkv, "rb").read() != content:
                with open(mkv, "wb") as f:
                    f.write(content)
        elif not os.path.exists(mkv):
            make_mkv(mkv, rel["audio"], rel["seconds"], rel.get("frame_size", frame_size(title)))
        data = open(mkv, "rb").read()
        total = (len(data) + PART - 1) // PART
        # Request acceptance needs an intact download to stop. Give it different article IDs
        # from the intentional gap fixture so reusing an output directory cannot fill the gap.
        complete = args.quality_replacement and rel.get("missing_article")
        article_key = f"{title}/complete" if complete else title
        segments = []
        for n in range(total):
            chunk = data[n * PART:(n + 1) * PART]
            begin, end = n * PART + 1, n * PART + len(chunk)
            msgid = f"{hashlib.sha1(f'{article_key}/{n}'.encode()).hexdigest()}@symaira.test"
            body = (
                f"=ybegin part={n + 1} total={total} line={LINE} size={len(data)} name={name}\r\n"
                f"=ypart begin={begin} end={end}\r\n".encode()
                + yenc_encode(chunk)
                + f"\r\n=yend size={len(chunk)} part={n + 1} pcrc32={zlib.crc32(chunk):08x}\r\n".encode()
            )
            headers = (
                f"From: symaira <test@symaira.test>\r\nNewsgroups: {GROUP}\r\n"
                f'Subject: [{title}] - "{name}" yEnc ({n + 1}/{total})\r\nMessage-ID: <{msgid}>\r\n'
            ).encode()
            missing = not complete and rel.get("missing_article") and n == total // 2
            if not missing:
                with open(os.path.join(articles, msgid), "wb") as f:
                    f.write(headers + b"\r\n" + body)
            segments.append((n + 1, len(body), msgid))
        segs = "".join(f'<segment bytes="{b}" number="{n}">{escape(m)}</segment>' for n, b, m in segments)
        nzb = (
            '<?xml version="1.0" encoding="UTF-8"?>\n'
            '<!DOCTYPE nzb PUBLIC "-//newzBin//DTD NZB 1.1//EN" "http://www.newzbin.com/DTD/nzb/nzb-1.1.dtd">\n'
            '<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">'
            f'<head><meta type="name">{escape(title)}</meta></head>'
            f'<file poster="symaira &lt;test@symaira.test&gt;" date="1794200000" '
            f'subject="[{escape(title)}] - &quot;{escape(name)}&quot; yEnc (1/{total})">'
            f"<groups><group>{GROUP}</group></groups><segments>{segs}</segments></file></nzb>"
        )
        nzb_path = os.path.join(files, f"{title}.nzb")
        open(nzb_path, "w").write(nzb)
        torrent, info_hash = make_torrent(mkv, name, args.tracker)
        torrent_path = os.path.join(files, f"{title}.torrent")
        open(torrent_path, "wb").write(torrent)
        index.append({
            "title": title, "imdb": rel.get("imdb"), "cat": rel["cat"], "size": len(data),
            "nzb_path": nzb_path, "torrent_path": torrent_path, "info_hash": info_hash,
            "mkv": mkv, "audio": rel.get("audio", []), "missing_article": bool(rel.get("missing_article")),
        })
    json.dump(index, open(os.path.join(args.out, "releases.json"), "w"), indent=1)
    print(json.dumps([{k: r[k] for k in ("title", "size", "info_hash")} for r in index], indent=1))


if __name__ == "__main__":
    main()
