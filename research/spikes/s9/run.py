#!/usr/bin/env python3
"""Spike S9 run: librqbit embedded, three checks.

1. swarm: Debian 13 netinst (arm64, free content, official torrent) from the real swarm; SHA-256
   against Debian's SHA256SUMS; RAM sampled; seeds for SEED_SECS, then the policy pauses it.
2. limits: own 200 MB test file on loopback, seeder -> engine -> leecher; the engine stops at a
   ratio of 1.0 (leecher gets the whole file) and, in a second run, after a seed time of 8 s
   with the upload throttled (leecher gets only part of it).
3. bind: the session binds to a named interface; an unknown interface fails closed; the real
   swarm bound to lo0 must not get data.

    python3 -I run.py OUT_DIR ENGINE_BINARY
"""
import hashlib
import json
import os
import subprocess
import sys

DEBIAN = "https://cdimage.debian.org/debian-cd/current/arm64/bt-cd/"
NAME = "debian-13.7.0-arm64-netinst.iso"


def bencode(v):
    if isinstance(v, int):
        return b"i%de" % v
    if isinstance(v, bytes):
        return b"%d:%s" % (len(v), v)
    if isinstance(v, str):
        return bencode(v.encode())
    if isinstance(v, list):
        return b"l" + b"".join(bencode(x) for x in v) + b"e"
    return b"d" + b"".join(bencode(k) + bencode(v[k]) for k in sorted(v)) + b"e"


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def run(engine, *args, timeout=2400):
    p = subprocess.run([engine, *args], capture_output=True, text=True, timeout=timeout)
    try:
        return json.loads(p.stdout.strip().splitlines()[-1])
    except (IndexError, json.JSONDecodeError):
        return {"error": "no report", "stdout": p.stdout[-500:], "stderr": p.stderr[-800:]}


def main():
    out, engine = os.path.abspath(sys.argv[1]), sys.argv[2]
    os.makedirs(out, exist_ok=True)
    results = {}

    # Own test content for the limit checks.
    src = os.path.join(out, "src")
    os.makedirs(src, exist_ok=True)
    blob = os.path.join(src, "s9-testdata.bin")
    if not os.path.exists(blob):
        with open(blob, "wb") as f:
            f.write(os.urandom(200 * 1024 * 1024))
    piece = 256 * 1024
    data = open(blob, "rb").read()
    info = {"name": "s9-testdata.bin", "length": len(data), "piece length": piece,
            "pieces": b"".join(hashlib.sha1(data[i:i + piece]).digest() for i in range(0, len(data), piece))}
    own = os.path.join(out, "s9-testdata.torrent")
    open(own, "wb").write(bencode({"info": info, "created by": "symaira-media spike s9"}))

    results["limits_ratio"] = run(engine, "limits", own, src, os.path.join(out, "w-ratio"), "1.0", "600", "0")
    lf = os.path.join(out, "w-ratio", "leecher", "s9-testdata.bin")
    results["limits_ratio"]["leecher_bit_equal"] = os.path.exists(lf) and sha256(lf) == sha256(blob)
    # 5 MB/s upload: 200 MB would take 40 s, the seed time stops it after 8 s.
    results["limits_seed_time"] = run(engine, "limits", own, src, os.path.join(out, "w-seedtime"), "1.0", "8", "5000000")

    results["bind_unknown"] = run(engine, "bind", "nonexistent0")
    results["bind_lo0"] = run(engine, "bind", "lo0")

    # Real swarm.
    tor = os.path.join(out, NAME + ".torrent")
    sums = os.path.join(out, "SHA256SUMS")
    subprocess.run(["curl", "-sSfL", "-o", tor, DEBIAN + NAME + ".torrent"], check=True)
    subprocess.run(["curl", "-sSfL", "-o", sums, DEBIAN.replace("bt-cd", "iso-cd") + "SHA256SUMS"], check=True)
    want = next(l.split()[0] for l in open(sums) if l.strip().endswith(NAME))
    results["swarm_bound_lo0"] = run(engine, "swarm", tor, os.path.join(out, "swarm-lo0"), "0", "lo0", "90")
    sw = run(engine, "swarm", tor, os.path.join(out, "swarm"), "30", "-", "1800")
    iso = os.path.join(out, "swarm", NAME)
    sw["sha256_ok"] = os.path.exists(iso) and sha256(iso) == want
    results["swarm"] = sw
    json.dump(results, open(os.path.join(out, "results.json"), "w"), indent=1)
    print(json.dumps(results, indent=1))


if __name__ == "__main__":
    main()
