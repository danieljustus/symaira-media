#!/usr/bin/env python3
"""Spike S3 fixtures: four releases from self-made content (R35), shaped like real Usenet posts.

    Alpha    RAR5 stored, 10 MB volumes, PAR2 10 %, no damage
    Bravo    RAR4 stored, old volume names (.rar, .r00 ...), PAR2 10 %, 3 articles missing
    Charlie  RAR5 compressed (-m3) with MKV, NFO and SRT, PAR2 8 %, one article with a flipped byte
    Delta    RAR5 stored, PAR2 2 %, 20 articles missing: beyond repair, must be detected

Every file of a release is posted as yEnc articles (768000 bytes per part, 128 per line) into
ARTICLES_DIR for tests/contract/nntpserver.py, plus one NZB per release. truth.json holds the
SHA-256 of every original file and the expected outcome. RAR comes from rarlab's own Linux
`rar` in a container (test tool only, never shipped); PAR2 from par2cmdline (same).

    python3 -I make_fixtures.py OUT_DIR
"""

import argparse
import hashlib
import json
import os
import random
import shutil
import subprocess
import tarfile
import zlib
from xml.sax.saxutils import escape

PART = 768_000
LINE = 128
GROUP = "alt.binaries.symaira.test"
RAR_URLS = {"rar": "https://www.rarlab.com/rar/rarlinux-x64-723.tar.gz",
            # RAR 7 no longer writes RAR4; old scene releases are RAR4.
            "rar6": "https://www.rarlab.com/rar/rarlinux-x64-624.tar.gz"}
# rarlab ships a glibc build for x86-64; it runs emulated on Apple silicon.
RAR_IMAGE = "debian:12-slim@sha256:734a72b3d6142a71993b4bc580ca01d8ca687f77a2c422d96a961d3376b179bc"

RELEASES = [
    {"name": "Alpha.2026.German.1080p.WEB.h264-S3TEST", "seconds": 48, "rar": ["-ma5", "-m0"],
     "par2": 10, "damage": None, "expect": "ok"},
    {"name": "Bravo.2026.German.1080p.WEB.h264-S3TEST", "seconds": 48, "rar": ["-ma4", "-m0", "-vn"], "tool": "rar6",
     "par2": 10, "damage": {"missing": 3}, "expect": "repaired"},
    {"name": "Charlie.2026.German.720p.WEB.h264-S3TEST", "seconds": 30, "rar": ["-ma5", "-m3"],
     "par2": 8, "damage": {"flip": 1}, "extras": True, "expect": "repaired"},
    {"name": "Delta.2026.German.720p.WEB.h264-S3TEST", "seconds": 30, "rar": ["-ma5", "-m0"],
     "par2": 2, "damage": {"missing": 20}, "expect": "insufficient"},
]


def yenc_encode(data):
    out = bytearray()
    col = 0
    for b in data:
        c = (b + 42) & 0xFF
        if c in (0, 10, 13, 61) or (col == 0 and c in (9, 32, 46)) or (col == LINE - 1 and c in (9, 32)):
            out += bytes((61, (c + 64) & 0xFF))
            col += 2
        else:
            out.append(c)
            col += 1
        if col >= LINE:
            out += b"\r\n"
            col = 0
    return bytes(out)


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def make_mkv(path, seconds):
    """Noisy test pattern: real H.264 that does not compress, German and English audio."""
    subprocess.run([
        "ffmpeg", "-v", "error", "-y",
        "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=25",
        "-f", "lavfi", "-i", "sine=frequency=440", "-f", "lavfi", "-i", "sine=frequency=660",
        "-t", str(seconds), "-vf", "noise=alls=30:allf=t",
        "-map", "0:v", "-map", "1:a", "-map", "2:a",
        "-c:v", "libx264", "-preset", "veryfast", "-b:v", "8M",
        "-c:a", "aac", "-b:a", "96k",
        "-metadata:s:a:0", "language=ger", "-metadata:s:a:1", "language=eng", path,
    ], check=True)


def make_extras(dirpath, stem):
    rnd = random.Random(stem)
    with open(os.path.join(dirpath, stem + ".nfo"), "w") as f:
        f.write("Symaira S3 test release, free content made with ffmpeg.\n" * 40)
    with open(os.path.join(dirpath, stem + ".srt"), "w") as f:
        for i in range(1, 20001):
            s = i * 3
            f.write(f"{i}\n00:{s // 3600 % 60:02d}:{s // 60 % 60:02d},000 --> 00:{s // 3600 % 60:02d}:{s // 60 % 60:02d},900\n")
            f.write(" ".join(rnd.choice(["Hallo", "Welt", "Test", "Usenet", "Symaira", "Film"]) for _ in range(8)) + "\n\n")


def ensure_rar(tools):
    for tool, url in RAR_URLS.items():
        base = tools if tool == "rar" else os.path.join(tools, tool)
        if not os.path.exists(os.path.join(base, "rar", "rar")):
            os.makedirs(base, exist_ok=True)
            tgz = os.path.join(base, "rarlinux.tar.gz")
            subprocess.run(["curl", "-sSL", "-A", "Mozilla/5.0", "-o", tgz, url], check=True)
            with tarfile.open(tgz) as t:
                t.extractall(base, filter="data")


def run_rar(out, workdir_rel, args, tool="rar"):
    exe = "/w/tools/rar/rar" if tool == "rar" else f"/w/tools/{tool}/rar/rar"
    subprocess.run(["docker", "run", "--rm", "--platform", "linux/amd64", "-v", f"{out}:/w", "-w", f"/w/{workdir_rel}",
                    RAR_IMAGE, exe, *args], check=True, stdout=subprocess.DEVNULL)


def post(path, articles, damage, rnd):
    """yEnc articles of one file; returns NZB segments and the damage applied."""
    data = open(path, "rb").read()
    name = os.path.basename(path)
    total = (len(data) + PART - 1) // PART
    segments, bodies = [], []
    for n in range(total):
        chunk = data[n * PART:(n + 1) * PART]
        msgid = f"{hashlib.sha1(f'{name}/{n}'.encode()).hexdigest()}@s3.symaira.test"
        body = (
            f"=ybegin part={n + 1} total={total} line={LINE} size={len(data)} name={name}\r\n"
            f"=ypart begin={n * PART + 1} end={n * PART + len(chunk)}\r\n".encode()
            + yenc_encode(chunk)
            + f"\r\n=yend size={len(chunk)} part={n + 1} pcrc32={zlib.crc32(chunk):08x}\r\n".encode()
        )
        bodies.append((msgid, body))
        segments.append((n + 1, len(body), msgid))
    return name, total, segments, bodies


def build(out):
    tools, src, rars, articles, nzbs = (os.path.join(out, d) for d in ("tools", "src", "rar", "articles", "nzb"))
    for d in (src, rars, articles, nzbs):
        os.makedirs(d, exist_ok=True)
    ensure_rar(tools)
    truth = {}
    for rel in RELEASES:
        name = rel["name"]
        rnd = random.Random(name)
        sdir = os.path.join(src, name)
        os.makedirs(sdir, exist_ok=True)
        mkv = os.path.join(sdir, name + ".mkv")
        if not os.path.exists(mkv):
            make_mkv(mkv, rel["seconds"])
        if rel.get("extras"):
            make_extras(sdir, name)
        originals = {f: sha256(os.path.join(sdir, f)) for f in sorted(os.listdir(sdir))}
        rdir = os.path.join(rars, name)
        shutil.rmtree(rdir, ignore_errors=True)
        os.makedirs(rdir)
        stem = name.lower()
        members = [f"/w/src/{name}/{f}" for f in sorted(os.listdir(sdir))]
        run_rar(out, f"rar/{name}", ["a", "-ep", "-v10m", "-idq", *rel["rar"], stem + ".rar", *members], rel.get("tool", "rar"))
        volumes = sorted(os.listdir(rdir))
        subprocess.run(["par2", "create", "-q", "-q", f"-r{rel['par2']}", "-n3", stem + ".par2", *volumes],
                       cwd=rdir, check=True)
        posted = sorted(os.listdir(rdir))
        # Damage only the RAR volumes, never the PAR2 files (like a real takedown or a bad server).
        all_bodies, files_xml, damage_log = [], [], []
        targets = []
        for i, f in enumerate(posted):
            fname, total, segments, bodies = post(os.path.join(rdir, f), articles, rel["damage"], rnd)
            all_bodies.append((fname, bodies))
            if not f.endswith(".par2"):
                targets += [(fname, k) for k in range(total)]
            segs = "".join(f'<segment bytes="{b}" number="{n}">{escape(m)}</segment>' for n, b, m in segments)
            subj = f'[{i + 1}/{len(posted)}] - "{fname}" yEnc (1/{total})'
            files_xml.append(f'<file poster="symaira &lt;s3@symaira.test&gt;" date="1794300000" subject="{escape(subj, {'"': '&quot;'})}">'
                             f"<groups><group>{GROUP}</group></groups><segments>{segs}</segments></file>")
        drop, flip = set(), set()
        if rel["damage"]:
            picks = rnd.sample(targets, rel["damage"].get("missing", 0) + rel["damage"].get("flip", 0))
            drop = set(picks[: rel["damage"].get("missing", 0)])
            flip = set(picks[rel["damage"].get("missing", 0):])
        for fname, bodies in all_bodies:
            for k, (msgid, body) in enumerate(bodies):
                key = (fname, k)
                if key in drop:
                    damage_log.append({"file": fname, "part": k + 1, "damage": "missing"})
                    path = os.path.join(articles, msgid)
                    if os.path.exists(path):
                        os.remove(path)
                    continue
                if key in flip:
                    body = bytearray(body)
                    pos = body.index(b"\r\n", body.index(b"=ypart")) + 2 + 1000
                    body[pos] = (body[pos] + 1) & 0xFF
                    if body[pos] in (10, 13, 61):
                        body[pos] = 65
                    body = bytes(body)
                    damage_log.append({"file": fname, "part": k + 1, "damage": "flipped byte"})
                head = (f"From: symaira <s3@symaira.test>\r\nNewsgroups: {GROUP}\r\n"
                        f'Subject: "{fname}" yEnc ({k + 1}/{len(bodies)})\r\nMessage-ID: <{msgid}>\r\n').encode()
                with open(os.path.join(articles, msgid), "wb") as fh:
                    fh.write(head + b"\r\n" + body)
        nzb = ('<?xml version="1.0" encoding="UTF-8"?>\n'
               '<!DOCTYPE nzb PUBLIC "-//newzBin//DTD NZB 1.1//EN" "http://www.newzbin.com/DTD/nzb/nzb-1.1.dtd">\n'
               '<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">'
               f'<head><meta type="name">{escape(name)}</meta></head>' + "".join(files_xml) + "</nzb>\n")
        open(os.path.join(nzbs, name + ".nzb"), "w").write(nzb)
        truth[name] = {"expect": rel["expect"], "originals": originals, "posted": posted,
                       "posted_sha256": {f: sha256(os.path.join(rdir, f)) for f in posted},
                       "damage": damage_log, "rar": rel["rar"], "par2_percent": rel["par2"]}
        print(name, len(posted), "files,", len(damage_log), "damaged articles")
    json.dump(truth, open(os.path.join(out, "truth.json"), "w"), indent=1)


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("out")
    build(os.path.abspath(ap.parse_args().out))
