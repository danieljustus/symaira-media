"""Regenerates the yEnc fixtures with the Python reference encoder of the contract tests.

    python3 -I make.py ../../../../../tests/contract/make_fixtures.py .
"""
import runpy, sys, zlib, random
m = runpy.run_path(sys.argv[1])
enc, LINE = m["yenc_encode"], m["LINE"]
rnd = random.Random(2026)
# Every byte value several times, plus runs of the critical ones so escapes land at line
# starts and ends; deterministic.
data = bytes(range(256)) * 4 + bytes(rnd.choice([214, 224, 227, 19, 0xDF, 0xF6, 4, 214]) for _ in range(700)) + bytes(rnd.randrange(256) for _ in range(1300))
open(sys.argv[2] + "/original.bin", "wb").write(data)
PART = 1100
total = (len(data) + PART - 1) // PART
for n in range(total):
    chunk = data[n * PART:(n + 1) * PART]
    begin, end = n * PART + 1, n * PART + len(chunk)
    body = (f"=ybegin part={n + 1} total={total} line={LINE} size={len(data)} name=reference.bin\r\n"
            f"=ypart begin={begin} end={end}\r\n".encode() + enc(chunk)
            + f"\r\n=yend size={len(chunk)} part={n + 1} pcrc32={zlib.crc32(chunk):08x}\r\n".encode())
    open(f"{sys.argv[2]}/part{n + 1}.txt", "wb").write(body)
print(len(data), total)
