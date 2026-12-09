#!/usr/bin/env python3
"""Spike S3 run: serves the fixtures with tests/contract/nntpserver.py and runs the engine for
every release with every RAR backend; compares the extracted files with the originals.

    python3 -I run.py OUT_DIR ENGINE_BINARY [CONNECTIONS]
"""
import json
import os
import socket
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
SERVER = os.path.join(HERE, "..", "..", "..", "tests", "contract", "nntpserver.py")
PORT = 11960
BACKENDS = ["unrar-rs", "rar", "7zz"]


def main():
    out, engine = os.path.abspath(sys.argv[1]), sys.argv[2]
    conns = sys.argv[3] if len(sys.argv) > 3 else "8"
    truth = json.load(open(os.path.join(out, "truth.json")))
    srv = subprocess.Popen([sys.executable, "-I", SERVER, os.path.join(out, "articles"), "--port", str(PORT)],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(50):
        try:
            socket.create_connection(("127.0.0.1", PORT), 0.2).close()
            break
        except OSError:
            time.sleep(0.1)
    results = {}
    try:
        for name, t in truth.items():
            for backend in BACKENDS:
                work = os.path.join(out, "work", f"{name}-{backend}")
                p = subprocess.run([engine, os.path.join(out, "nzb", name + ".nzb"), f"127.0.0.1:{PORT}", conns, work, backend],
                                   capture_output=True, text=True, timeout=900)
                if p.returncode != 0:
                    results[f"{name} {backend}"] = {"verdict": "CRASH", "stderr": p.stderr[-800:]}
                    continue
                r = json.loads(p.stdout)
                ex = r.get("extract") or {}
                got = ex.get("sha256") or {}
                par2 = r["par2"]["status"]
                if t["expect"] == "insufficient":
                    verdict = "PASS" if par2 == "Insufficient" and not got else "FAIL"
                else:
                    want_par2 = "Verified" if t["expect"] == "ok" else "Repaired"
                    bit_equal = got == t["originals"]
                    volumes_equal = all(r["posted_sha256"].get(f) == h for f, h in t["posted_sha256"].items())
                    verdict = "PASS" if par2 == want_par2 and bit_equal and volumes_equal else "FAIL"
                results[f"{name} {backend}"] = {
                    "verdict": verdict, "expect": t["expect"], "par2": par2,
                    "missing_articles": r["download"]["missing_articles"], "crc_mismatch": len(r["download"]["crc_mismatch"]),
                    "repaired_blocks": r["par2"].get("recovery_blocks_used"), "extract_error": ex.get("error"),
                    "bit_equal": got == t["originals"] if got else None,
                    "download_mb_s": round(r["download"]["mb_per_s"], 1), "par2_s": round(r["par2"].get("seconds", 0), 2),
                    "extract_s": round(ex.get("seconds", 0), 2) if ex else None,
                }
    finally:
        srv.terminate()
    print(json.dumps(results, indent=1))
    json.dump(results, open(os.path.join(out, "results.json"), "w"), indent=1)


if __name__ == "__main__":
    main()
