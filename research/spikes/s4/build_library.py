"""Spike S4: build a realistic library tree for the idle-memory measurement.

Folder names are the 338 real names of the spike S7 sample (kept outside the repo).
Films get one file, series 2 seasons with 10 episodes each. Every file is a symlink to one
real video, so ffprobe runs for real while no media is copied. Writes only below OUT.

    python3 -I build_library.py SAMPLE_JSON VIDEO OUT
"""

import json
import os
import re
import sys


def safe(name: str) -> str:
    return re.sub(r'[/\\:*?"<>|]', " ", name).strip() or "x"


def main() -> None:
    sample_path, video, out = sys.argv[1], os.path.abspath(sys.argv[2]), sys.argv[3]
    sample = json.load(open(sample_path, encoding="utf-8"))
    counts = {"movie": 0, "series": 0, "files": 0}
    seen = set()
    for item in sample:
        name, media = safe(item["name"]), item["media"]
        if (media, name) in seen:
            continue
        seen.add((media, name))
        if media == "movie":
            folder = os.path.join(out, "Filme", name)
            os.makedirs(folder, exist_ok=True)
            os.symlink(video, os.path.join(folder, f"{name}.mkv"))
            counts["files"] += 1
        else:
            for season in (1, 2):
                folder = os.path.join(out, "Serien", name, f"Season {season:02d}")
                os.makedirs(folder, exist_ok=True)
                for episode in range(1, 11):
                    file = f"{name} - S{season:02d}E{episode:02d}.mkv"
                    os.symlink(video, os.path.join(folder, file))
                    counts["files"] += 1
        counts[media] += 1
    print(json.dumps(counts))


if __name__ == "__main__":
    main()
